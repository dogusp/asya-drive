//! The newest log lines, kept in memory for "Save diagnostics" (DESIGN §9.5).
//!
//! They are kept in their parts, not as text: what a report may hold is decided field by field
//! (`asya_drive_core`), and a line that was already put together could not be taken apart again. Nothing
//! here is written anywhere, and nothing here is safe to show as it is.
//!
//! What is kept does not follow [`ENV_VAR`](crate::ENV_VAR): a problem that has happened is no use to a
//! report when its lines were turned off, and a report full of `trace` lines reaches back a minute. It is
//! `info` and up of our own crates and `warn` and up of all others, at most [`KEPT_LINES`] lines and
//! [`KEPT_BYTES`]; the oldest make room.

use std::{
    collections::VecDeque,
    error::Error as StdError,
    fmt::{self, Write as _},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::SystemTime,
};

use tracing::{
    Event, Level, Metadata, Subscriber,
    field::{Field, Visit},
    level_filters::LevelFilter,
};
use tracing_subscriber::{Layer, filter::Targets, layer::Context, registry::LookupSpan};

use crate::{OUR_TARGETS, chain};

/// The most lines kept.
pub const KEPT_LINES: usize = 2_000;

/// About the most memory they take.
pub const KEPT_BYTES: usize = 1024 * 1024;

/// The most bytes kept of the message and of each value.
const TEXT_CAP: usize = 512;

/// What stands where a text was cut.
const CUT: &str = "…";

/// The value of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A number, as it is written.
    Number(String),
    /// Yes or no.
    Flag(bool),
    /// Anything else: text, however it was recorded.
    Text(String),
}

/// One line.
#[derive(Debug)]
pub struct Entry {
    /// When it was logged. A clock that was set back meanwhile gives a later line an earlier time.
    pub time: SystemTime,
    /// Its level and target.
    pub metadata: &'static Metadata<'static>,
    /// The message.
    pub message: String,
    /// The fields with their names, in the order they were given.
    pub fields: Vec<(&'static str, Value)>,
}

impl Entry {
    fn new(event: &Event<'_>) -> Self {
        let mut entry = Self {
            time: SystemTime::now(),
            metadata: event.metadata(),
            message: String::new(),
            fields: Vec::new(),
        };
        event.record(&mut entry);
        entry
    }

    /// Its level.
    #[must_use]
    pub fn level(&self) -> Level {
        *self.metadata.level()
    }

    /// Whether one of our own crates logged it, whose messages are fixed sentences.
    #[must_use]
    pub fn is_ours(&self) -> bool {
        self.metadata.target().starts_with(OUR_TARGETS)
    }

    /// About the memory it takes.
    fn size(&self) -> usize {
        let fields = self.fields.iter().map(|(_, value)| {
            let text = match value {
                Value::Number(text) | Value::Text(text) => text.len(),
                Value::Flag(_) => 0,
            };
            size_of::<(&str, Value)>() + text
        });
        size_of::<Self>() + self.message.len() + fields.sum::<usize>()
    }

    fn text(&mut self, field: &Field, text: String) {
        if field.name() == "message" {
            self.message = text;
        } else {
            self.fields.push((field.name(), Value::Text(text)));
        }
    }

    fn number(&mut self, field: &Field, number: String) {
        self.fields.push((field.name(), Value::Number(number)));
    }
}

impl Visit for Entry {
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.number(field, value.to_string());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.number(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.number(field, value.to_string());
    }

    fn record_i128(&mut self, field: &Field, value: i128) {
        self.number(field, value.to_string());
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        self.number(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields.push((field.name(), Value::Flag(value)));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.text(field, bounded(format_args!("{value}")));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn StdError + 'static)) {
        self.text(field, bounded(format_args!("{}", chain(value))));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.text(field, bounded(format_args!("{value:?}")));
    }
}

/// `text`, at most [`TEXT_CAP`] bytes of it. What is cut is cut after a whole word: half an address or
/// half a token would not be known for one any more.
fn bounded(text: fmt::Arguments<'_>) -> String {
    struct Bounded {
        text: String,
        cut: bool,
    }

    impl fmt::Write for Bounded {
        fn write_str(&mut self, more: &str) -> fmt::Result {
            let mut end = more.len().min(TEXT_CAP - self.text.len());
            while !more.is_char_boundary(end) {
                end -= 1;
            }
            self.text.push_str(&more[..end]);
            self.cut = end < more.len();
            // Ends the writing: the rest would not be kept.
            if self.cut { Err(fmt::Error) } else { Ok(()) }
        }
    }

    let mut kept = Bounded {
        text: String::new(),
        cut: false,
    };
    // An error is the end set above, or one of the value's own, whose text so far is kept.
    let _ = kept.write_fmt(text);
    if kept.cut {
        let whole = kept.text.trim_end_matches(|c: char| !c.is_whitespace());
        let end = whole.len();
        kept.text.truncate(end);
        kept.text.push_str(CUT);
    }
    kept.text
}

#[derive(Debug, Default)]
struct Ring {
    entries: VecDeque<Arc<Entry>>,
    bytes: usize,
}

/// The lines kept. Cloning shares them.
#[derive(Debug, Clone, Default)]
pub struct Recent(Arc<Mutex<Ring>>);

/// The lines of this process, once [`init`](crate::init) was asked to keep them.
static KEPT: OnceLock<Recent> = OnceLock::new();

/// The newest lines this process logged, the oldest first; none when [`init`](crate::init) was not asked
/// to keep them.
#[must_use]
pub fn recent() -> Vec<Arc<Entry>> {
    KEPT.get().map(Recent::entries).unwrap_or_default()
}

impl Recent {
    /// Makes these the lines [`recent`] gives.
    pub(crate) fn keep(self) {
        // `init` succeeds once in a process, and only then is this called.
        let _ = KEPT.set(self);
    }

    /// The lines, the oldest first.
    #[must_use]
    pub fn entries(&self) -> Vec<Arc<Entry>> {
        self.ring(|ring| ring.entries.iter().cloned().collect())
    }

    /// The lines `log` logs on this thread, kept as [`init`](crate::init) keeps them: for tests of what
    /// is made of them.
    #[must_use]
    pub fn of(log: impl FnOnce()) -> Vec<Arc<Entry>> {
        use tracing_subscriber::layer::SubscriberExt as _;
        let recent = Self::default();
        let subscriber = tracing_subscriber::Registry::default().with(recent.layer());
        tracing::subscriber::with_default(subscriber, log);
        recent.entries()
    }

    /// Fills it, whatever else is logged.
    pub(crate) fn layer<S>(&self) -> Box<dyn Layer<S> + Send + Sync>
    where
        S: Subscriber + for<'span> LookupSpan<'span>,
    {
        let filter = Targets::new()
            .with_default(LevelFilter::WARN)
            .with_target(OUR_TARGETS, LevelFilter::INFO);
        Keeper(self.clone()).with_filter(filter).boxed()
    }

    fn ring<T>(&self, use_it: impl FnOnce(&mut Ring) -> T) -> T {
        use_it(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn add(&self, entry: Entry) {
        let size = entry.size();
        self.ring(|ring| {
            ring.bytes += size;
            ring.entries.push_back(Arc::new(entry));
            while ring.entries.len() > KEPT_LINES || ring.bytes > KEPT_BYTES {
                let Some(oldest) = ring.entries.pop_front() else {
                    break;
                };
                ring.bytes = ring.bytes.saturating_sub(oldest.size());
            }
        });
    }
}

/// The layer that keeps events.
struct Keeper(Recent);

impl<S: Subscriber> Layer<S> for Keeper {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        // Its values are written before the lock is taken: they may log themselves.
        self.0.add(Entry::new(event));
    }
}

#[cfg(test)]
mod tests {
    use tracing_subscriber::layer::SubscriberExt as _;

    use super::*;

    fn text(value: &str) -> Value {
        Value::Text(value.to_owned())
    }

    #[test]
    fn a_line_is_kept_in_its_parts() {
        let before = SystemTime::now();
        let entries = Recent::of(|| {
            let error = std::io::Error::other("no");
            tracing::warn!(
                target: "asya_drive_test",
                name = %"a b",
                error = &error as &(dyn StdError + 'static),
                count = 3_u64,
                left = -2_i64,
                on = true,
                kind = ?Some(1),
                "a message"
            );
        });
        let [entry] = entries.as_slice() else {
            panic!("{entries:?}");
        };
        assert_eq!(entry.level(), Level::WARN);
        assert!(entry.is_ours());
        assert!((before..=SystemTime::now()).contains(&entry.time));
        assert_eq!(entry.message, "a message");
        assert_eq!(
            entry.fields,
            [
                ("name", text("a b")),
                ("error", text("no")),
                ("count", Value::Number("3".to_owned())),
                ("left", Value::Number("-2".to_owned())),
                ("on", Value::Flag(true)),
                ("kind", text("Some(1)")),
            ]
        );
    }

    #[test]
    fn ours_are_kept_from_info_and_others_from_warn() {
        let entries = Recent::of(|| {
            tracing::debug!(target: "asya_drived", "our debug");
            tracing::info!(target: "asya_drived::service", "our info");
            tracing::info!(target: "zbus", "their info");
            tracing::warn!(target: "zbus::connection", "their warning");
        });
        let messages: Vec<&str> = entries.iter().map(|entry| entry.message.as_str()).collect();
        assert_eq!(messages, ["our info", "their warning"]);
        assert!(!entries[1].is_ours());
    }

    #[test]
    fn only_the_newest_lines_are_kept() {
        let entries = Recent::of(|| {
            for n in 0..KEPT_LINES + 10 {
                tracing::info!(target: "asya_drive_test", n, "line");
            }
        });
        assert_eq!(entries.len(), KEPT_LINES);
        let number = |entry: &Entry| entry.fields[0].1.clone();
        assert_eq!(number(&entries[0]), Value::Number("10".to_owned()));
        let last = (KEPT_LINES + 9).to_string();
        assert_eq!(number(&entries[KEPT_LINES - 1]), Value::Number(last));
    }

    #[test]
    fn long_lines_take_no_more_memory_than_allowed() {
        let long = "word ".repeat(10_000);
        let recent = Recent::default();
        let subscriber = tracing_subscriber::Registry::default().with(recent.layer());
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..KEPT_LINES {
                tracing::info!(target: "asya_drive_test", a = %long, b = ?long, c = long, "line");
            }
        });
        let entries = recent.entries();
        let bytes: usize = entries.iter().map(|entry| entry.size()).sum();
        assert!(bytes <= KEPT_BYTES, "{bytes}");
        assert_eq!(bytes, recent.ring(|ring| ring.bytes));
        assert!(entries.len() > 100 && entries.len() < KEPT_LINES);
    }

    #[test]
    fn a_text_is_cut_after_a_whole_word() {
        let token = "x".repeat(TEXT_CAP);
        let cut = bounded(format_args!("the token {token}"));
        assert_eq!(cut, "the token …");
        assert_eq!(bounded(format_args!("{token}y")), "…");
        assert_eq!(bounded(format_args!("{token}")), token);
        let cut = bounded(format_args!("{}", "ü ".repeat(TEXT_CAP)));
        assert!(cut.len() <= TEXT_CAP + CUT.len() && cut.ends_with(CUT));
    }
}

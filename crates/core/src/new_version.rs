//! Whether there is a newer version of Asya Drive (DESIGN §21): asked at GitHub's public list of releases when the
//! user presses the button or uses the command, and at no other time. Nothing is downloaded or installed, and
//! nothing about the user is sent. Also what the build says of this version: its package and its day.
//!
//! What GitHub answers is untrusted. Its tag and its date are read, each checked for its shape, and nothing else
//! of it is kept, shown or logged.

mod number;

use std::{
    error::Error as StdError,
    io::ErrorKind,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime},
};

use asya_drive_auth::{
    Error as RequestError, cap_text,
    http::{self, Reach},
};
use asya_drive_ipc::types::{InstallKind, NewVersion, NewVersionResult};
use asya_drive_log::chain;
use asya_drive_onedrive::Timestamp;
use serde::Deserialize;
use tokio::sync::watch;
use tracing::{debug, info};

use crate::{cancel::Cancel, unix_now};
use number::Version;

/// GitHub's word for the project's newest release that is neither a draft nor a pre-release.
const LATEST: &str = "https://api.github.com/repos/dogusp/asya-drive/releases/latest";

/// GitHub wants a name; the version is nobody's business.
const USER_AGENT: &str = "asya-drive";

/// How long asking may take, all of it.
const LIMIT: Duration = Duration::from_secs(15);

/// The largest answer that is read, in bytes.
const ANSWER_MAX: usize = 1024 * 1024;

/// The shortest wait GitHub asks for once it takes no more questions, in seconds.
const WAIT_MIN: i64 = 60;
/// The longest wait that is believed, in seconds; GitHub counts by the hour.
const WAIT_MAX: i64 = 24 * 60 * 60;

/// The package this is built for; `packaging/build-programs.sh` sets it.
const INSTALL_KIND: Option<&str> = option_env!("ASYA_DRIVE_INSTALL_KIND");
/// The day this version was released, `YYYY-MM-DD`; the same script takes it from the changelog.
const RELEASED: Option<&str> = option_env!("ASYA_DRIVE_RELEASED");

/// The package this program came in.
pub(crate) fn install_kind() -> InstallKind {
    kind_of(INSTALL_KIND)
}

/// The package a build named; without a name, or with one nobody knows, it counts as built from source.
fn kind_of(name: Option<&str>) -> InstallKind {
    match name.map(InstallKind::from_name) {
        None | Some(InstallKind::Unknown) => InstallKind::Source,
        Some(kind) => kind,
    }
}

/// The day this version was released, in seconds since 1970; `None` for one that was not.
pub(crate) fn released_at() -> Option<i64> {
    RELEASED.and_then(day)
}

/// `YYYY-MM-DD` in seconds since 1970, at noon in UTC: that is the same day nearly everywhere.
fn day(text: &str) -> Option<i64> {
    (text.len() == 10)
        .then(|| moment(&format!("{text}T12:00:00Z")))
        .flatten()
}

/// A date and time as GitHub writes it, in seconds since 1970; `None` for what is none, or lies before 1970.
fn moment(text: &str) -> Option<i64> {
    let at = Timestamp::parse(text)?.unix_millis() / 1000;
    (at > 0).then_some(at)
}

/// Whom to ask, and as which version.
#[derive(Debug)]
struct Source {
    address: String,
    reach: Reach,
    /// This program's own version.
    own: &'static str,
    limit: Duration,
}

/// Asks for a newer version, one question at a time. Cloning shares it.
#[derive(Debug, Clone)]
pub(crate) struct NewVersions {
    source: Arc<Source>,
    asking: Arc<Mutex<Turn>>,
}

/// Whose turn it is.
#[derive(Debug, Default)]
struct Turn {
    /// The last question, until it is cancelled.
    asking: Option<Asking>,
    /// The daemon stops: nothing is asked any more.
    is_closed: bool,
}

/// One question to GitHub.
#[derive(Debug)]
struct Asking {
    answer: watch::Receiver<Option<NewVersion>>,
    cancel: Cancel,
}

impl Asking {
    /// Whether the answer is still to come. The task that asks holds the sender until it has told it.
    fn is_open(&self) -> bool {
        self.answer.borrow().is_none() && self.answer.has_changed().is_ok()
    }
}

impl Turn {
    /// Cancels the question that is open.
    fn end(&mut self) {
        if let Some(asking) = self.asking.take() {
            asking.cancel.cancel();
        }
    }
}

impl NewVersions {
    /// At GitHub. Nothing is asked until [`NewVersions::check`].
    pub(crate) fn at_github() -> Self {
        Self::of(Source {
            address: LATEST.to_owned(),
            reach: Reach::HttpsOnly,
            own: env!("CARGO_PKG_VERSION"),
            limit: LIMIT,
        })
    }

    fn of(source: Source) -> Self {
        Self {
            source: Arc::new(source),
            asking: Arc::default(),
        }
    }

    /// Asks, or waits for the answer to what is being asked. `online` is what the desktop says of the network. It
    /// keeps nothing from being asked, as the desktop can be wrong; it only decides what a failure is called.
    pub(crate) async fn check(&self, online: Option<bool>) -> NewVersion {
        let mut answer = self.ask_or_join(online);
        let told = answer
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|told| told.clone());
        // The task ended without a word: the daemon stops, or it is broken.
        told.unwrap_or_else(|| failed("asking ended without an answer"))
    }

    /// Ends the question that is open; whoever waits for it hears `cancelled` at once. The next
    /// [`NewVersions::check`] asks anew.
    pub(crate) fn cancel(&self) {
        self.turn().end();
    }

    /// The same for good: every later [`NewVersions::check`] is answered `cancelled`, and nothing is sent.
    pub(crate) fn stop(&self) {
        let mut turn = self.turn();
        turn.is_closed = true;
        turn.end();
    }

    fn turn(&self) -> MutexGuard<'_, Turn> {
        self.asking.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ask_or_join(&self, online: Option<bool>) -> watch::Receiver<Option<NewVersion>> {
        let mut turn = self.turn();
        if turn.is_closed {
            return watch::channel(Some(NewVersion::new(NewVersionResult::Cancelled))).1;
        }
        if let Some(open) = turn.asking.as_ref().filter(|asking| asking.is_open()) {
            debug!("the newest version is being asked for already");
            return open.answer.clone();
        }
        let (tell, answer) = watch::channel(None);
        let cancel = Cancel::new();
        turn.asking = Some(Asking {
            answer: answer.clone(),
            cancel: cancel.clone(),
        });
        let source = Arc::clone(&self.source);
        // A task of its own: it goes on for the others when the one who began it leaves.
        tokio::spawn(async move {
            info!("the user asks whether there is a newer version");
            let ended = tokio::select! {
                biased;
                () = cancel.cancelled() => NewVersion::new(NewVersionResult::Cancelled),
                ended = tokio::time::timeout(source.limit, ask(&source, online)) => {
                    ended.unwrap_or_else(|_| too_late(online))
                }
            };
            info!(
                result = ?ended.result,
                details = ended.details.as_deref(),
                "asking for a newer version ended"
            );
            tell.send_replace(Some(ended));
        });
        answer
    }
}

/// It did not work, and why: in our words, or in those of the system's network and TLS.
fn failed(details: impl Into<String>) -> NewVersion {
    NewVersion {
        details: Some(cap_text(details.into())),
        ..NewVersion::new(NewVersionResult::Failed)
    }
}

/// The time was over. Without a network that is what it looks like where packets just disappear.
fn too_late(online: Option<bool>) -> NewVersion {
    if online == Some(false) {
        NewVersion::new(NewVersionResult::Offline)
    } else {
        failed("GitHub took too long to answer")
    }
}

/// Sends the one request.
async fn ask(source: &Source, online: Option<bool>) -> NewVersion {
    let reach = source.reach;
    // Reads the system's certificates. Made for this one question, so that nothing stays that could ask another.
    let client = tokio::task::spawn_blocking(move || http::build_client(USER_AGENT, reach));
    let client = match client.await {
        Ok(Ok(client)) => client,
        Ok(Err(error)) => return failed(chain(&error)),
        Err(error) => return failed(error.to_string()),
    };
    let request = client
        .get(&source.address)
        .header("Accept", "application/vnd.github+json");
    let answer = match request.send().await {
        Ok(answer) => answer,
        Err(error) => {
            let connecting = error.is_connect();
            return no_answer(&error.without_url(), connecting, online);
        }
    };
    match answer.status().as_u16() {
        200 => {}
        404 => return NewVersion::new(NewVersionResult::None),
        status @ (403 | 429) => {
            let headers = answer.headers();
            let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<i64>().ok();
            return refused(
                status,
                http::retry_after(headers, SystemTime::now()),
                number("x-ratelimit-remaining"),
                number("x-ratelimit-reset"),
                unix_now(),
            );
        }
        status => return failed(format!("GitHub answered with HTTP status {status}")),
    }
    match http::read_body_capped(answer, ANSWER_MAX).await {
        Ok(body) => read(&body, source.own),
        Err(RequestError::InvalidResponse { reason }) => failed(reason),
        Err(error) => failed(chain(&error)),
    }
}

/// Nothing came back: there is no network, or GitHub cannot be reached through it. `connecting` when there was no
/// connection yet: with the desktop's word that there is no network, that is why.
fn no_answer(
    error: &(dyn StdError + 'static),
    connecting: bool,
    online: Option<bool>,
) -> NewVersion {
    let kinds: Vec<ErrorKind> = std::iter::successors(Some(error), |&error| error.source())
        .filter_map(|error| error.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind)
        .collect();
    let no_way = kinds.iter().any(|kind| {
        matches!(
            kind,
            ErrorKind::NetworkUnreachable
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkDown
                | ErrorKind::AddrNotAvailable
        )
    });
    // A name that cannot be looked up has no kind of its own in Rust. That is what being offline looks like
    // where no desktop says it; where one says that there is a network, it is not that.
    let no_name = !kinds.is_empty()
        && !kinds.iter().any(|kind| {
            matches!(
                kind,
                ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::NotConnected
                    | ErrorKind::BrokenPipe
                    | ErrorKind::PermissionDenied
                    | ErrorKind::TimedOut
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::InvalidData
                    | ErrorKind::InvalidInput
                    | ErrorKind::Interrupted
                    // TLS.
                    | ErrorKind::Other
            )
        });
    let is_offline = match online {
        Some(false) => true,
        Some(true) => no_way,
        None => no_way || no_name,
    };
    if connecting && is_offline {
        debug!(error = %chain(error), "GitHub cannot be reached without a network");
        return NewVersion::new(NewVersionResult::Offline);
    }
    failed(chain(error))
}

/// GitHub refused with a 403 or a 429: too many questions, when it says so (its "Rate limits for the REST API"),
/// until `retry_after`, or until `reset` once none are `remaining`.
fn refused(
    status: u16,
    retry_after: Option<Duration>,
    remaining: Option<i64>,
    reset: Option<i64>,
    now: i64,
) -> NewVersion {
    let is_used_up = remaining == Some(0);
    if status == 403 && retry_after.is_none() && !is_used_up {
        return failed("GitHub answered with HTTP status 403");
    }
    let wait = match retry_after {
        Some(wait) => i64::try_from(wait.as_secs()).ok(),
        None => reset
            .filter(|_| is_used_up)
            .and_then(|reset| reset.checked_sub(now))
            .filter(|wait| *wait > 0),
    };
    NewVersion {
        retry_at: wait
            .filter(|wait| *wait <= WAIT_MAX)
            .map(|wait| now.saturating_add(wait.max(WAIT_MIN))),
        ..NewVersion::new(NewVersionResult::Limited)
    }
}

/// What is read of GitHub's answer. Its addresses are not: Asya Drive knows where its page is.
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    published_at: Option<String>,
}

/// What the answer means for the version `own`.
fn read(body: &[u8], own: &str) -> NewVersion {
    // The parser's error can hold a piece of the answer.
    let Ok(release) = serde_json::from_slice::<Release>(body) else {
        return failed("GitHub's answer could not be understood");
    };
    let newest = release.tag_name.strip_prefix('v').unwrap_or_default();
    let (Some(theirs), Some(ours)) = (Version::parse(newest), Version::parse(own)) else {
        return failed("GitHub's newest release has no version for a name");
    };
    NewVersion {
        version: Some(newest.to_owned()),
        released_at: release.published_at.as_deref().and_then(moment),
        ..NewVersion::new(match theirs.precedence(&ours) {
            std::cmp::Ordering::Equal => NewVersionResult::Newest,
            std::cmp::Ordering::Greater => NewVersionResult::Newer,
            std::cmp::Ordering::Less => NewVersionResult::Ahead,
        })
    }
}

/// For the fuzz target: reads `body` as GitHub's answer, and says whether it named a version.
///
/// # Panics
///
/// When something of it got through that has not the shape of a version or a date.
#[cfg(feature = "fuzzing")]
pub(crate) fn read_for_fuzzing(body: &[u8]) -> bool {
    let read = read(body, "1.2.3-rc.1");
    let Some(version) = &read.version else {
        assert_eq!(read.result, NewVersionResult::Failed);
        assert_eq!(read.released_at, None);
        return false;
    };
    assert!(
        asya_drive_ipc::types::release_page(version).is_some(),
        "a version without a page"
    );
    assert!(read.released_at.is_none_or(|at| at > 0), "an odd date");
    assert_eq!(read.details, None);
    true
}

#[cfg(test)]
mod tests;

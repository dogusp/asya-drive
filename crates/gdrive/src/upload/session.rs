//! An upload session: its address, and what Google answers there
//! (<https://developers.google.com/workspace/drive/api/guides/manage-uploads#resumable>).

use std::fmt;
use std::time::SystemTime;

use bytes::Bytes;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, HeaderMap, RANGE};
use secrecy::{ExposeSecret as _, SecretString};
use url::{Host, Url};
use zeroize::Zeroizing;

use super::{Upload, UploadEnd, made};
use crate::endpoints::Endpoints;
use crate::error::Error;
use crate::hash::{FileContent, Md5Hasher};
use crate::http;
use crate::ids::InvalidValue;
use crate::my_drive::{ItemAnswer, MyDrive, parse_item};
use crate::write::{NO_ITEM, WriteRefusal, no, refusal};

/// The longest address of a session accepted, in bytes.
const MAX_ADDRESS_LEN: usize = 16 * 1024;

/// The address of an upload session. **Whoever has it can write the file**, without signing in
/// (Google's guide sends no token to it, and neither does this crate), so it is a secret: `Debug`
/// prints nothing of it, it is wiped when dropped, never logged, and no error holds it.
///
/// The one place it may be stored is the account's state database, with the upload it belongs to,
/// and only until the upload ends or a week has passed.
#[derive(Clone)]
pub struct SessionUrl(SecretString);

impl SessionUrl {
    /// An address from the state database, as [`expose_secret`](Self::expose_secret) gave it.
    ///
    /// # Errors
    ///
    /// [`InvalidValue`] unless it is 1 to 16384 bytes of visible ASCII. Where it points is
    /// checked every time it is used.
    pub fn new(address: String) -> Result<Self, InvalidValue> {
        let address = Zeroizing::new(address);
        let what = "an upload address";
        if address.is_empty() || address.len() > MAX_ADDRESS_LEN {
            Err(InvalidValue::new(what, "must be 1 to 16384 bytes long"))
        } else if !address.bytes().all(|byte| byte.is_ascii_graphic()) {
            Err(InvalidValue::new(what, "must be visible ASCII"))
        } else {
            Ok(Self(SecretString::from(address.as_str())))
        }
    }

    /// The address itself, for the state database only.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }

    /// The address to send to; `None` when it is not one content may go to: `https` on its own
    /// port at `googleapis.com`, under `/upload/`. The fake server's in tests.
    pub(crate) fn checked(&self, endpoints: &Endpoints) -> Option<Url> {
        let url = Url::parse(self.expose_secret()).ok()?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !url.path().starts_with("/upload/")
        {
            return None;
        }
        let is_googles = url.scheme() == "https"
            && url.port().is_none()
            && matches!(url.host(), Some(Host::Domain(name))
                if name == "googleapis.com" || name.ends_with(".googleapis.com"));
        (is_googles || endpoints.is_test && endpoints.is_ours(&url)).then_some(url)
    }
}

impl fmt::Debug for SessionUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionUrl([redacted])")
    }
}

/// Everything an upload session is about but its address: **stored with the address, whole, every
/// time it changes**. It ties the address to one content and one place, and says what was sent, so
/// that nothing else can ever be added to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadRecord {
    /// The upload the session was made for.
    pub upload: Upload,
    /// What Google said it has: the length of that beginning of the file, and its hash.
    pub sent: FileContent,
    /// What it has once the part now on its way has arrived; as `sent` when none is.
    pub sending: FileContent,
}

impl UploadRecord {
    pub(super) fn new(upload: &Upload) -> Self {
        let nothing = FileContent::hashed(&Md5Hasher::new());
        Self {
            upload: upload.clone(),
            sent: nothing,
            sending: nothing,
        }
    }
}

/// An upload session: its address, and what it is about. There is no copying it: an old copy
/// would not know what was sent since.
#[derive(Debug)]
pub struct UploadSession {
    url: SessionUrl,
    pub(super) record: UploadRecord,
    /// Made by this process just now: nothing has been sent, so there is nothing to ask.
    pub(super) fresh: bool,
}

impl UploadSession {
    pub(super) fn new(url: SessionUrl, record: UploadRecord) -> Self {
        Self {
            url,
            record,
            fresh: true,
        }
    }

    /// A session from the state database: its address and the newest record stored with it.
    #[must_use]
    pub fn stored(url: SessionUrl, record: UploadRecord) -> Self {
        Self {
            url,
            record,
            fresh: false,
        }
    }

    /// Its address, to be stored.
    #[must_use]
    pub fn url(&self) -> &SessionUrl {
        &self.url
    }

    /// What it is about, to be stored.
    #[must_use]
    pub fn record(&self) -> &UploadRecord {
        &self.record
    }
}

/// Where an upload stands after a request.
pub(super) enum Step {
    End(UploadEnd),
    /// Google wants the bytes from here on.
    At(u64),
    /// There is no such session any more.
    Over,
    /// It got no further, for this reason.
    Stalled(Error),
}

/// How many bytes Google has, by the `Range` of a `308`: `bytes=0-42` are 43. Without one it has
/// none. `None` for anything else: guessing would leave a hole in the file.
pub(crate) fn received_range(range: Option<&str>) -> Option<u64> {
    let Some(range) = range else {
        return Some(0);
    };
    // Google's guide writes `bytes=0-42`; without the unit it says the same.
    let range = range.trim();
    let end = range
        .strip_prefix("bytes=")
        .unwrap_or(range)
        .strip_prefix("0-")?;
    let is_number = !end.is_empty() && end.bytes().all(|byte| byte.is_ascii_digit());
    is_number.then(|| end.parse::<u64>().ok()?.checked_add(1))?
}

fn received(headers: &HeaderMap) -> Option<u64> {
    match headers.get(RANGE) {
        None => received_range(None),
        Some(range) => received_range(Some(range.to_str().ok()?)),
    }
}

impl MyDrive {
    /// Asks a session how much it has.
    pub(super) async fn stands(
        &self,
        session: &UploadSession,
        attempt: u32,
    ) -> Result<Step, Error> {
        self.drive.wait_out().await?;
        self.put(session, Bytes::new(), None, attempt).await
    }

    /// One request to the session: the part from `from` on, or the question where it stands.
    /// Sent once and at once; no token goes with it. `attempt` counts the tries without progress.
    pub(super) async fn put(
        &self,
        session: &UploadSession,
        part: Bytes,
        from: Option<u64>,
        attempt: u32,
    ) -> Result<Step, Error> {
        let drive = &self.drive;
        let upload = &session.record.upload;
        let total = upload.content.size;
        let Some(url) = session.url.checked(&drive.inner.endpoints) else {
            // Damaged in the database: the upload is started again.
            return Ok(Step::Over);
        };
        let length = part.len();
        let range = match from {
            Some(from) => {
                let end = u64::try_from(length)
                    .ok()
                    .and_then(|length| from.checked_add(length)?.checked_sub(1))
                    .ok_or(NO_ITEM)?;
                format!("bytes {from}-{end}/{total}")
            }
            None => format!("bytes */{total}"),
        };
        let request = drive
            .inner
            .http
            .put(url)
            .header(CONTENT_RANGE, range)
            .header(CONTENT_LENGTH, length)
            .timeout(http::time_limit(drive.timing(), length))
            .body(part);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => return Ok(Step::Stalled(Error::offline(error))),
        };
        if response.status() == StatusCode::PERMANENT_REDIRECT {
            // "Resume Incomplete", which is what this number means here.
            return Ok(match received(response.headers()) {
                // Google took nothing of the part. Sent again at once, that could go on for ever.
                Some(received) if from.is_some_and(|from| received <= from) => {
                    Step::Stalled(Error::InvalidResponse {
                        reason: "an upload session takes nothing of what is sent",
                    })
                }
                Some(received) => Step::At(received),
                None => Step::Stalled(Error::InvalidResponse {
                    reason: "an upload session does not say what it has",
                }),
            });
        }
        if response.status().is_success() {
            let item = http::read_body(response, http::BODY_CAP)
                .await
                .and_then(|body| parse_item(&body, self.root(), upload.to.id()));
            let made = match item {
                Ok(ItemAnswer::Present(item)) => made(upload, item),
                Ok(_) => Err(NO_ITEM),
                Err(error) => Err(error),
            };
            return Ok(match made {
                Ok(written) => Step::End(UploadEnd::Written(written)),
                // It is made, and only the item can say what it is.
                Err(error) => {
                    tracing::debug!(%error, "an upload ended with an answer of no use");
                    Step::Over
                }
            });
        }
        if response.status() == StatusCode::NOT_FOUND {
            // Over, whatever else it would say.
            return Ok(Step::Over);
        }
        let asked = http::retry_after(response.headers(), SystemTime::now());
        let Ok(failure) = http::read_failure(response).await else {
            // Perhaps only "slower", which does not end the session.
            return Ok(Step::Stalled(http::UNHEARD));
        };
        tracing::debug!(
            status = failure.status,
            reason = failure.reason(),
            "an upload session answered with an error"
        );
        if failure.is_rate_limit() || (failure.status == 503 && asked.is_some()) {
            let wait = drive.slow_down(&failure, asked, attempt);
            let error = Error::Throttled {
                retry_after: Some(wait),
            };
            return if wait > drive.timing().retry.max_retry_after {
                Err(error)
            } else {
                Ok(Step::Stalled(error))
            };
        }
        if http::may_pass(failure.status) {
            return Ok(Step::Stalled(failure.into_error()));
        }
        if failure.status != 401 && failure.is_about_the_account() {
            return Err(failure.into_error());
        }
        Ok(match refusal(&failure) {
            // Google's guide: any other error, a `403` too, means that the session is over. Whether
            // the account may write the file is what the new start says.
            WriteRefusal::Rejected(_) | WriteRefusal::NotAllowed(_) => Step::Over,
            refusal => Step::End(UploadEnd::Written(no(refusal))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_at_google_or_nowhere() {
        let google = Endpoints::google().unwrap();
        let checked = |address: &str| {
            SessionUrl::new(address.to_owned())
                .ok()
                .and_then(|url| url.checked(&google))
                .is_some()
        };
        assert!(checked(
            "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&upload_id=x"
        ));
        for address in [
            "http://www.googleapis.com/upload/drive/v3/files?upload_id=x",
            "https://www.googleapis.com/drive/v3/files",
            "https://googleapis.com.example/upload/x",
            "https://notgoogleapis.com/upload/x",
            "https://www.googleapis.com:8443/upload/x",
            "https://a@www.googleapis.com/upload/x",
            "https://192.0.2.1/upload/x",
            "/upload/x",
            "",
            "https://www.googleapis.com/upload/x y",
        ] {
            assert!(!checked(address), "{address}");
        }
    }

    #[test]
    fn an_address_is_never_printed() {
        let url = SessionUrl::new("https://www.googleapis.com/upload/x?upload_id=s3cret".into());
        assert!(!format!("{:?}", url.unwrap()).contains("s3cret"));
    }

    #[test]
    fn what_google_has_is_said_exactly_or_not_known() {
        for (range, received) in [
            (None, Some(0)),
            (Some("bytes=0-42"), Some(43)),
            (Some("0-42"), Some(43)),
            (Some("bytes=0-0"), Some(1)),
            (Some("bytes=5-42"), None),
            (Some("bytes=0-"), None),
            (Some("bytes=0-+4"), None),
            (Some("bytes=0-18446744073709551615"), None),
            (Some(""), None),
        ] {
            assert_eq!(received_range(range), received, "{range:?}");
        }
    }
}

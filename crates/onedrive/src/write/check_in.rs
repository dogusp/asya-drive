//! Files that are checked out: what Graph says of it, and checking one in (ARCHITECTURE §5,
//! "SharePoint libraries").
//!
//! A library may be set up so that every new file is checked out to who uploaded it. Nobody else sees
//! such a file until it is checked in.

use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use crate::error::Error;
use crate::graph::{Answer, Graph};
use crate::http;
use crate::item::ItemAnswer;
use crate::items::{DriveId, ItemId, Publication, PublicationLevel, RawPublication, publication};
use crate::listing::{drive_address, provider};
use crate::write::request::{Fault, Payload, Reply, classify};
use crate::write::{THROTTLED, WriteRefusal};

/// The fields asked of an item to learn whether it is checked out. Graph leaves `publication` out of
/// every answer that was not asked for it (Microsoft's `driveItem` page), and it is not among the fields
/// of the drive's listing.
const FIELDS: &str = "$select=id,publication";

/// What came of [`Graph::check_in`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CheckedIn {
    /// Checked in: others see the file. Its `eTag` may be another one by now.
    Done,
    /// It is not checked out: an earlier attempt did it, or somebody else.
    AlreadyIn,
    /// Not done: [`WriteRefusal::Locked`] when somebody else has it checked out or it is open
    /// somewhere, [`WriteRefusal::Gone`], [`WriteRefusal::NoPermission`], or
    /// [`WriteRefusal::Rejected`], which is also what a library answers that wants its required
    /// columns filled in first.
    Refused(WriteRefusal),
}

#[derive(Deserialize)]
struct RawPublished {
    id: String,
    #[serde(default)]
    publication: Option<RawPublication>,
}

/// Parses Graph's answer about the publication of `asked`.
pub(crate) fn parse_publication(body: &[u8], asked: &ItemId) -> Result<Option<Publication>, Error> {
    let raw: RawPublished = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "an item's publication is not valid",
    })?;
    if !raw.id.eq_ignore_ascii_case(asked.as_str()) {
        return Err(Error::InvalidResponse {
            reason: "Graph answered with another item than the one asked for",
        });
    }
    Ok(raw.publication.map(publication))
}

impl Graph {
    /// Whether `item` is checked out, and by whom (`GET …/items/{item-id}?$select=id,publication`), with
    /// the account's own permission. `None` where Graph does not say, as in a personal drive.
    ///
    /// Ask after an upload whose item came without it
    /// ([`DriveItem::publication`](crate::DriveItem::publication)): no answer of Graph's has to have it.
    ///
    /// # Errors
    ///
    /// [`Error::Provider`] with `404` for an item that is not there, which proves nothing
    /// ([`item`](Self::item) does), and the errors of every Graph call.
    pub async fn publication(
        &self,
        drive: &DriveId,
        item: &ItemId,
    ) -> Result<Option<Publication>, Error> {
        let path = ["items", item.as_str()];
        let url = drive_address(self.endpoints(), drive, &path, Some(FIELDS))?;
        match self.get_url(url, http::BODY_CAP, None).await? {
            Answer::Ok(body) => parse_publication(&body, item),
            Answer::Failed { details, .. } => Err(provider(details)),
        }
    }

    /// Checks a file in (`POST …/items/{item-id}/checkin`), so that others see it, with the account's own
    /// permission. No comment is given, and the library's own rules say what kind of version it
    /// becomes.
    ///
    /// **Only for a file this upload created** ([`UploadTo::New`](crate::UploadTo::New)). A file that was
    /// there before and is checked out was checked out by somebody on purpose, the user included,
    /// and checking it in shows others what they may not be meant to see yet. This crate cannot tell
    /// the two apart; it only leaves alone what is checked out to somebody else.
    ///
    /// # Errors
    ///
    /// Nothing is known to have been done; the same call again is safe.
    pub async fn check_in(&self, drive: &DriveId, item: &ItemId) -> Result<CheckedIn, Error> {
        match self.publication(drive, item).await {
            Ok(Some(now)) if now.level == PublicationLevel::Published => {
                return Ok(CheckedIn::AlreadyIn);
            }
            Ok(Some(now)) if self.is_anothers(&now) => {
                return Ok(CheckedIn::Refused(WriteRefusal::Locked));
            }
            Ok(_) => {}
            Err(error) => return self.perhaps_gone(drive, item, error).await,
        }
        let path = ["items", item.as_str(), "checkin"];
        let url = drive_address(self.endpoints(), drive, &path, None)?;
        // Graph's page does not say that the comment may be left out.
        let body = Payload::json(&json!({ "comment": "" }));
        match self.write(Method::POST, url, None, body).await? {
            Reply::Done(_) => Ok(CheckedIn::Done),
            Reply::Lost(lost) => match self.publication(drive, item).await {
                Ok(Some(now)) if now.level == PublicationLevel::Published => {
                    Ok(CheckedIn::AlreadyIn)
                }
                Ok(_) => Err(lost),
                Err(asked) => Err(http::unresolved(lost, asked)),
            },
            Reply::Refused { details, error } => {
                let refusal = match classify(details.clone(), &error) {
                    Fault::NotFound(error) => return self.perhaps_gone(drive, item, error).await,
                    Fault::Throttled => return Err(THROTTLED),
                    Fault::Refused(refusal) => refusal,
                    // The request has neither a condition nor a name.
                    Fault::Changed | Fault::Taken => WriteRefusal::Rejected(Box::new(details)),
                };
                // Somebody may have checked it in since the look.
                Ok(match self.publication(drive, item).await {
                    Ok(Some(now)) if now.level == PublicationLevel::Published => {
                        CheckedIn::AlreadyIn
                    }
                    _ => CheckedIn::Refused(refusal),
                })
            }
        }
    }

    /// Whether the file is known to be checked out to somebody other than the account's user. Only in
    /// an organisation is a user's id in Graph the one in the sign-in.
    fn is_anothers(&self, now: &Publication) -> bool {
        let user = self.session().id_claims();
        let holder = now.checked_out_by.as_ref().and_then(|by| by.id.as_deref());
        match (holder, user.object_id.as_deref()) {
            (Some(holder), Some(user_id)) => {
                !user.tenant_id.is_personal_accounts() && !holder.eq_ignore_ascii_case(user_id)
            }
            _ => false,
        }
    }

    /// `error`, unless it is a `404` and the item is proven to be gone.
    async fn perhaps_gone(
        &self,
        drive: &DriveId,
        item: &ItemId,
        error: Error,
    ) -> Result<CheckedIn, Error> {
        let is_missing = matches!(
            &error,
            Error::Provider { details } if details.http_status == Some(404)
        );
        if is_missing && matches!(self.item(drive, item).await?, ItemAnswer::Gone(_)) {
            return Ok(CheckedIn::Refused(WriteRefusal::Gone));
        }
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_about_the_publication_is_read() {
        let asked = ItemId::new("A!1").unwrap();
        let parse = |body: &str| parse_publication(body.as_bytes(), &asked);
        let out = parse(r#"{"id":"a!1","publication":{"level":"checkout","versionId":"0.1"}}"#);
        assert_eq!(
            out.unwrap().map(|now| now.level),
            Some(PublicationLevel::CheckedOut)
        );
        for silent in [r#"{"id":"A!1"}"#, r#"{"id":"A!1","publication":null}"#] {
            assert_eq!(parse(silent).unwrap(), None);
        }
        for bad in [
            "",
            "{}",
            r#"{"id":"B!1","publication":{"level":"published"}}"#,
            r#"{"id":"A!1","publication":"published"}"#,
        ] {
            assert!(
                matches!(parse(bad), Err(Error::InvalidResponse { .. })),
                "{bad}"
            );
        }
    }
}

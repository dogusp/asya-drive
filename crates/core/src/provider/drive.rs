//! An account's drive as its change feed reads it (`crate::feed`): pages of changes and answers about
//! single items, in the words of the state database. Nothing is judged here: both the provider's crate and
//! the database check their own input, and what one accepts and the other does not makes the whole page
//! refused, never an item left out.
//!
//! OneDrive's words are translated in `crate::remote`. Google's are in `crates/engine`, which needs the
//! same translation for what it uploads and moves: there is one, so both see an item as the same.

use asya_drive_engine::{Drive as _, GoogleDrive};
use asya_drive_gdrive as google;
use asya_drive_log::chain;
use asya_drive_onedrive::{self as onedrive, Graph};
use asya_drive_state::{Answer, Cursor, DeltaPage, Failure, ItemId};
use tracing::warn;

use super::Error;
use crate::{live::OutOfReach, remote};

/// The drive of one account.
#[derive(Clone)]
pub(crate) enum Drive {
    OneDrive { graph: Graph, id: onedrive::DriveId },
    Google(google::MyDrive),
}

/// What asking for a page came to: the page, or why the feed cannot go on from there.
pub(crate) type Paged = Result<DeltaPage, Failure>;

impl Drive {
    /// `None` when `id` is none of OneDrive's.
    pub(super) fn onedrive(graph: Graph, id: &str) -> Option<Self> {
        let id = onedrive::DriveId::new(id).ok()?;
        Some(Self::OneDrive { graph, id })
    }

    /// Why this library cannot be reached; `None` when it can. A drive that is no library any more is as good as gone.
    pub(crate) async fn out_of_reach(&self) -> Result<Option<OutOfReach>, Error> {
        let Self::OneDrive { graph, id } = self else {
            return Ok(None);
        };
        Ok(match graph.library(id).await? {
            onedrive::Found::There(_) => None,
            onedrive::Found::NoAccess => Some(OutOfReach::NoAccess),
            onedrive::Found::Nothing | onedrive::Found::SomethingElse => Some(OutOfReach::NotFound),
        })
    }

    /// Asks for the page at `cursor`, the whole drive's first when that has no link.
    pub(crate) async fn page(&self, cursor: &Cursor) -> Result<Paged, Error> {
        let link = cursor.link().map(asya_drive_state::DeltaLink::as_str);
        let answer = match self {
            Self::OneDrive { graph, id } => onedrive_page(graph, id, link).await,
            Self::Google(drive) => my_drive_page(drive, link).await,
        };
        match answer {
            Err(error) => match error.unusable() {
                Some(reason) => {
                    warn!(%reason, "a page of a drive's changes was refused");
                    Ok(Err(Failure::PageRefused))
                }
                None => Err(error),
            },
            answered => answered,
        }
    }

    /// Asks for one item by its id.
    pub(crate) async fn item(&self, id: &ItemId) -> Result<Answer, Error> {
        const NO_ID: &str = "an item's id is none that can be asked for";
        const UNUSABLE: &str = "an item of the drive cannot be used";
        match self {
            Self::OneDrive { graph, id: drive } => {
                let invalid = |reason| onedrive::Error::InvalidResponse { reason };
                let asked = remote::asked(id).ok_or_else(|| invalid(NO_ID))?;
                let said = graph.item(drive, &asked).await?;
                Ok(remote::answer(said).map_err(|_| invalid(UNUSABLE))?)
            }
            Self::Google(drive) => Ok(GoogleDrive::new(drive.clone()).ask(id).await?),
        }
    }
}

impl Error {
    /// What was wrong with an answer that did not have the documented form.
    fn unusable(&self) -> Option<&'static str> {
        match self {
            Self::OneDrive(onedrive::Error::InvalidResponse { reason })
            | Self::Google(google::Error::InvalidResponse { reason }) => Some(reason),
            _ => None,
        }
    }
}

/// The page as the database takes it, or that it is refused.
fn taken(page: Result<DeltaPage, asya_drive_state::InvalidValue>) -> Paged {
    page.map_err(|error| {
        warn!(error = %chain(&error), "a page of a drive's changes was refused");
        Failure::PageRefused
    })
}

async fn onedrive_page(
    graph: &Graph,
    drive: &onedrive::DriveId,
    link: Option<&str>,
) -> Result<Paged, Error> {
    let link = match link.map(onedrive::GraphLink::new) {
        None => None,
        Some(Ok(link)) => Some(link),
        // Damaged, or stored under other rules: as good as refused.
        Some(Err(_)) => return Ok(Err(Failure::LinkRefused)),
    };
    let from = link
        .as_ref()
        .map_or(onedrive::DeltaFrom::Start, onedrive::DeltaFrom::Link);
    Ok(match graph.delta_page(drive, from).await? {
        onedrive::DeltaAnswer::Page(page) => taken(remote::page(page)),
        onedrive::DeltaAnswer::Resync(kind) => Err(Failure::Resync(remote::resync(kind))),
        onedrive::DeltaAnswer::LinkRefused(_) => Err(Failure::LinkRefused),
    })
}

async fn my_drive_page(drive: &google::MyDrive, link: Option<&str>) -> Result<Paged, Error> {
    let cursor = match link.map(google::Cursor::new) {
        None => None,
        Some(Ok(cursor)) => Some(cursor),
        Some(Err(_)) => return Ok(Err(Failure::LinkRefused)),
    };
    let from = cursor
        .as_ref()
        .map_or(google::ReadFrom::Start, google::ReadFrom::Cursor);
    Ok(match drive.feed_page(from).await? {
        // The drive's top folder is in the first page already: `feed_page` puts it there.
        google::FeedAnswer::Page(page) => taken(GoogleDrive::delta_page(page)),
        // Whatever the reason, it is this cursor's: the listing starts again, and what was left out of it
        // is asked for before it counts as gone.
        google::FeedAnswer::Resync(_) => Err(Failure::LinkRefused),
    })
}

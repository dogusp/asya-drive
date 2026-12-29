//! Who is signed in, which drive that is, and how full it is.

use serde::Deserialize;

use crate::client::GoogleDrive;
use crate::error::Error;
use crate::http::BODY_CAP;
use crate::ids::ItemId;
use crate::items::{Lenient, Number, RawItem, item_id};

/// The most ids one request gives (Google's limit).
pub const MAX_NEW_IDS: u16 = 1000;

/// Who signed in, and their drive. A folder on the disk is bound to `root`: items are only ever
/// compared with the drive that has it.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccountIdentity {
    /// Google's id of the user (`permissionId`), the same whatever their e-mail address is.
    pub user_id: String,
    /// The user's e-mail address. Google documents that it may be left out.
    pub email: Option<String>,
    /// The user's name, only to be shown.
    pub display_name: Option<String>,
    /// The root folder of their My Drive: the identity of the drive.
    pub root: ItemId,
}

impl std::fmt::Debug for AccountIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountIdentity").finish_non_exhaustive()
    }
}

/// How full the account is (`storageQuota`), in bytes. Google counts Drive, Gmail and Photos
/// together; in an organisation that shares its storage `limit` and `usage` are the
/// organisation's. What Google does not say is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Quota {
    /// How much there is; `None` when there is no limit.
    pub limit: Option<u64>,
    /// How much is used by everything.
    pub usage: Option<u64>,
    /// How much of that is in Drive, its trash too.
    pub usage_in_drive: Option<u64>,
    /// How much of that is in Drive's trash.
    pub usage_in_trash: Option<u64>,
}

impl Quota {
    /// How much is free, when there is a limit and both are known.
    #[must_use]
    pub fn free(&self) -> Option<u64> {
        Some(self.limit?.saturating_sub(self.usage?))
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawAbout {
    user: Lenient<RawUser>,
    storage_quota: Lenient<RawQuota>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawUser {
    permission_id: Lenient<String>,
    email_address: Lenient<String>,
    display_name: Lenient<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawQuota {
    limit: Lenient<Number>,
    usage: Lenient<Number>,
    usage_in_drive: Lenient<Number>,
    usage_in_drive_trash: Lenient<Number>,
}

#[derive(Deserialize)]
struct RawIds {
    ids: Vec<String>,
}

fn parse_about(body: &[u8]) -> Result<RawAbout, Error> {
    serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "Google's description of the account is not valid",
    })
}

fn parse_user(body: &[u8]) -> Result<(String, Option<String>, Option<String>), Error> {
    let some = |text: Lenient<String>| text.0.filter(|text| !text.trim().is_empty());
    let user = parse_about(body)?.user.0.unwrap_or_default();
    let id = some(user.permission_id).ok_or(Error::InvalidResponse {
        reason: "Google does not say who is signed in",
    })?;
    Ok((id, some(user.email_address), some(user.display_name)))
}

pub(crate) fn parse_quota(body: &[u8]) -> Result<Quota, Error> {
    let number = |number: Lenient<Number>| number.0.and_then(Number::value);
    let quota = parse_about(body)?.storage_quota.0.unwrap_or_default();
    Ok(Quota {
        limit: number(quota.limit),
        usage: number(quota.usage),
        usage_in_drive: number(quota.usage_in_drive),
        usage_in_trash: number(quota.usage_in_drive_trash),
    })
}

/// The id of the item in `body`, which was asked for as `root`.
fn parse_root(body: &[u8]) -> Result<ItemId, Error> {
    let raw: RawItem = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "the drive's root is not valid",
    })?;
    item_id(&raw.id)
}

fn parse_ids(body: &[u8], count: u16) -> Result<Vec<ItemId>, Error> {
    let raw: RawIds = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "Google's new ids are not valid",
    })?;
    if raw.ids.len() != usize::from(count) {
        return Err(Error::InvalidResponse {
            reason: "Google did not give as many ids as were asked for",
        });
    }
    raw.ids.iter().map(|id| item_id(id)).collect()
}

impl GoogleDrive {
    /// Who is signed in and which drive is theirs (`about.get`, then the folder Google calls
    /// `root`). Compare both with what is stored before anything is synced.
    ///
    /// # Errors
    ///
    /// [`Error::ApiNotEnabled`], [`Error::PermissionsNotGranted`] and
    /// [`Error::BlockedByPolicy`] are likely here first, since this is the first call after a
    /// sign-in; and the errors of every call.
    pub async fn identity(&self) -> Result<AccountIdentity, Error> {
        let fields = [("fields", "user(permissionId,emailAddress,displayName)")];
        let about = self.inner.endpoints.address("drive/v3/about", &fields)?;
        let (user_id, email, display_name) = parse_user(&self.read_ok(about, BODY_CAP).await?)?;
        Ok(AccountIdentity {
            user_id,
            email,
            display_name,
            root: self.root().await?,
        })
    }

    /// The id of the root folder of the account's My Drive.
    pub(crate) async fn root(&self) -> Result<ItemId, Error> {
        let url = (self.inner.endpoints).address("drive/v3/files/root", &[("fields", "id")])?;
        parse_root(&self.read_ok(url, BODY_CAP).await?)
    }

    /// How full the account is.
    ///
    /// # Errors
    ///
    /// Those of every call.
    pub async fn quota(&self) -> Result<Quota, Error> {
        let fields = [("fields", "storageQuota")];
        let url = self.inner.endpoints.address("drive/v3/about", &fields)?;
        parse_quota(&self.read_ok(url, BODY_CAP).await?)
    }

    /// `count` ids for folders and files that are still to be created (`files.generateIds`), at
    /// most [`MAX_NEW_IDS`]. Take one for each new item and **store it before the item is
    /// created**: with it the same creation can be asked for again after a lost answer or a
    /// restart, and never makes a second item.
    ///
    /// # Errors
    ///
    /// Those of every call. Nothing is asked when `count` is zero.
    pub async fn new_ids(&self, count: u16) -> Result<Vec<ItemId>, Error> {
        let count = count.min(MAX_NEW_IDS);
        if count == 0 {
            return Ok(Vec::new());
        }
        let number = count.to_string();
        let query = [
            ("count", number.as_str()),
            ("space", "drive"),
            ("fields", "ids"),
        ];
        let url = (self.inner.endpoints).address("drive/v3/files/generateIds", &query)?;
        parse_ids(&self.read_ok(url, BODY_CAP).await?, count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quota_is_what_google_says_and_no_more() {
        let body = br#"{"storageQuota":{"limit":"16106127360","usage":"100","usageInDrive":"60","usageInDriveTrash":"10"}}"#;
        let quota = parse_quota(body).unwrap();
        assert_eq!(quota.limit, Some(16_106_127_360));
        assert_eq!(quota.free(), Some(16_106_127_260));
        assert_eq!(quota.usage_in_trash, Some(10));
        let unlimited = parse_quota(br#"{"storageQuota":{"usage":"100"}}"#).unwrap();
        assert_eq!((unlimited.limit, unlimited.free()), (None, None));
        let over = parse_quota(br#"{"storageQuota":{"limit":"5","usage":"9"}}"#).unwrap();
        assert_eq!(over.free(), Some(0));
        assert_eq!(parse_quota(b"{}").unwrap(), Quota::default());
        assert!(parse_quota(b"<html>").is_err());
    }

    #[test]
    fn a_user_has_an_id_and_perhaps_an_address() {
        let (id, email, name) =
            parse_user(br#"{"user":{"permissionId":"0123","displayName":" "}}"#).unwrap();
        assert_eq!((id.as_str(), email, name), ("0123", None, None));
        assert!(parse_user(br#"{"user":{"emailAddress":"a@example.com"}}"#).is_err());
        assert!(parse_user(b"{}").is_err());
    }

    #[test]
    fn new_ids_are_as_many_as_asked_for_and_usable() {
        assert_eq!(parse_ids(br#"{"ids":["a","b"]}"#, 2).unwrap().len(), 2);
        assert!(parse_ids(br#"{"ids":["a"]}"#, 2).is_err());
        assert!(parse_ids(br#"{"ids":["a/b"]}"#, 1).is_err());
        assert!(parse_ids(b"{}", 1).is_err());
    }
}

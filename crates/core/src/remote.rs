//! What Microsoft's change feed says (`crates/onedrive`), in the words of the state database
//! (`crates/state`). Nothing is judged here: both crates check their own input, and what one
//! accepts and the other does not makes the whole page refused, never an item left out.

use asya_drive_onedrive as provider;
use asya_drive_state::{
    Answer, DeltaItem, DeltaLink, DeltaPage, InvalidValue, ItemId, ItemKind, PageLink, RemoteEntry,
    ResyncKind, Tombstone, UnusableItem, UnusableReason,
};

/// A page as the state database takes it.
pub(crate) fn page(page: provider::DeltaPage) -> Result<DeltaPage, InvalidValue> {
    Ok(DeltaPage {
        items: page
            .items
            .into_iter()
            .map(change)
            .collect::<Result<_, _>>()?,
        link: match page.link {
            provider::DeltaPageLink::Next(link) => PageLink::Next(DeltaLink::new(link.as_str())?),
            provider::DeltaPageLink::Final(link) => PageLink::Final(DeltaLink::new(link.as_str())?),
        },
    })
}

/// What the provider said about a resync; what it left open is the more careful kind.
pub(crate) fn resync(kind: provider::ResyncKind) -> ResyncKind {
    match kind {
        provider::ResyncKind::ApplyDifferences => ResyncKind::ApplyDifferences,
        _ => ResyncKind::UploadDifferences,
    }
}

/// The provider's answer about one item it was asked for by id.
pub(crate) fn answer(answer: provider::ItemAnswer) -> Result<Answer, InvalidValue> {
    Ok(match answer {
        provider::ItemAnswer::Present(item) => {
            Answer::Item(change(provider::ItemChange::Present(*item))?)
        }
        provider::ItemAnswer::Unusable(item) => {
            Answer::Item(change(provider::ItemChange::Unusable(*item))?)
        }
        provider::ItemAnswer::Gone(_) => Answer::NotFound,
    })
}

/// An item's id as the provider takes it.
pub(crate) fn asked(id: &ItemId) -> Option<provider::ItemId> {
    provider::ItemId::new(id.as_str()).ok()
}

fn id(id: &provider::ItemId) -> Result<ItemId, InvalidValue> {
    ItemId::new(id.as_str())
}

fn parent(parent: Option<&provider::ParentReference>) -> Result<Option<ItemId>, InvalidValue> {
    parent.map(|parent| id(&parent.id)).transpose()
}

fn change(change: provider::ItemChange) -> Result<DeltaItem, InvalidValue> {
    Ok(match change {
        provider::ItemChange::Present(item) => {
            let hash = match &item.kind {
                provider::ItemKind::File { hash, .. } => hash.known().map(|hash| hash.to_string()),
                _ => None,
            };
            let kind = kind(&item.kind);
            DeltaItem::Present(RemoteEntry {
                id: id(&item.id)?,
                // The top folder is in nothing, whatever Graph adds to it.
                parent: if kind == ItemKind::Root {
                    None
                } else {
                    parent(item.parent.as_ref())?
                },
                // At OneDrive an item is in one folder.
                also_in: Vec::new(),
                name: item.name.as_str().to_owned(),
                kind,
                size: item.size,
                hash,
                etag: item.etag,
                ctag: item.ctag,
                modified_ms: modified(
                    kind,
                    item.modified.map(provider::Timestamp::unix_millis),
                    item.last_modified.map(provider::Timestamp::unix_millis),
                ),
            })
        }
        provider::ItemChange::Unusable(item) => DeltaItem::Unusable(UnusableItem {
            id: id(&item.id)?,
            reason: match item.reason {
                provider::UnusableReason::NoParent => UnusableReason::NoParent,
                provider::UnusableReason::InvalidParent => UnusableReason::InvalidParent,
                provider::UnusableReason::OwnParent => UnusableReason::OwnParent,
                provider::UnusableReason::OtherDrive => UnusableReason::OtherDrive,
                // `Name`, and what a later version of the crate adds: the item is held back
                // either way.
                _ => UnusableReason::Name,
            },
            name: item.name,
            parent: item.parent.as_ref().map(id).transpose()?,
        }),
        provider::ItemChange::Deleted(item) => DeltaItem::Deleted(Tombstone {
            id: id(&item.id)?,
            parent: parent(item.parent.as_ref())?,
            name: item.name.map(|name| name.as_str().to_owned()),
            // Graph may leave out what a deleted item was.
            kind: Some(kind(&item.kind)).filter(|kind| *kind != ItemKind::Unknown),
        }),
    })
}

/// When an item was changed. For a file that is the time `by_device`, as the device said that it came from. A
/// folder that is copied to the drive can bring an old one along too, and only the service knows when it
/// came; its time is for telling what is new on the drive (`syncing::absent`), so it is the later of both.
fn modified(kind: ItemKind, by_device: Option<i64>, by_service: Option<i64>) -> Option<i64> {
    if kind == ItemKind::Folder {
        by_device.max(by_service)
    } else {
        by_device
    }
}

fn kind(kind: &provider::ItemKind) -> ItemKind {
    match kind {
        provider::ItemKind::Root => ItemKind::Root,
        provider::ItemKind::Folder { .. } => ItemKind::Folder,
        provider::ItemKind::File { .. } => ItemKind::File,
        provider::ItemKind::Package { .. } => ItemKind::Package,
        provider::ItemKind::Shortcut(_) => ItemKind::Shortcut,
        // `Unknown`, and what a later version of the crate adds.
        _ => ItemKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_as_new_as_the_service_says_and_a_file_as_its_device_does() {
        for (kind, by_device, by_service, expected) in [
            (ItemKind::Folder, Some(5), Some(9), Some(9)),
            (ItemKind::Folder, Some(9), Some(5), Some(9)),
            (ItemKind::Folder, None, Some(5), Some(5)),
            (ItemKind::Folder, None, None, None),
            (ItemKind::File, Some(5), Some(9), Some(5)),
            (ItemKind::File, None, Some(9), None),
        ] {
            assert_eq!(modified(kind, by_device, by_service), expected, "{kind:?}");
        }
    }
}

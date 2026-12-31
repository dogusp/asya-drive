//! The answers about libraries as the interface carries them (`asya_drive_ipc::types`).
//!
//! A question about sites that has no answer is told in the answer itself, with its reason; only a question that was
//! refused is an error of the call.

use std::time::Duration;

use asya_drive_ipc::{DaemonError, types as wire};

use super::{
    Access, Added, AddedLibrary, AddressLeadsTo, FoundFolder, FoundLibrary, FoundSite, Libraries,
    LibraryDetails, LibraryShortcut, LibrarySummary, OutOfReach, Permission, Sites, SitesAccess,
    SitesError, StartsWith, Writing,
};

impl From<LibrarySummary> for wire::LibrarySummary {
    fn from(library: LibrarySummary) -> Self {
        Self {
            id: library.id,
            account: library.account,
            site: library.site,
            library: library.library,
            state: library.state,
            setup_finished: library.setup_finished,
            read_only: library.read_only,
        }
    }
}

/// What the library's status says too is left to that.
impl From<LibraryDetails> for wire::LibraryDetails {
    fn from(details: LibraryDetails) -> Self {
        Self {
            address: details.address,
            organisation: details.organisation,
            writing: details.writing.into(),
            read_only_news: details.read_only_news.then_some(true),
            starts_with: details.starts_with.map(|folder| wire::StartFolder {
                id: folder.id,
                name: folder.name,
            }),
        }
    }
}

impl From<wire::StartFolder> for StartsWith {
    fn from(folder: wire::StartFolder) -> Self {
        Self {
            id: folder.id,
            name: folder.name,
        }
    }
}

impl From<Writing> for wire::Writing {
    fn from(writing: Writing) -> Self {
        match writing {
            Writing::NotKnown => Self::NotKnown,
            Writing::Possible => Self::Possible,
            Writing::CheckOut => Self::CheckOut,
            Writing::RequiredColumns => Self::RequiredColumns,
            Writing::Approval => Self::Approval,
            Writing::Protected => Self::Protected,
            Writing::Refused => Self::Refused,
        }
    }
}

impl From<OutOfReach> for wire::OutOfReach {
    fn from(why: OutOfReach) -> Self {
        match why {
            OutOfReach::NoAccess => Self::NoAccess,
            OutOfReach::NotFound => Self::NotFound,
        }
    }
}

/// The permission a caller named; `None` for one this version does not know.
pub(crate) fn permission(permission: wire::Permission) -> Option<Permission> {
    match permission {
        wire::Permission::Sites => Some(Permission::Sites),
        wire::Permission::Uploads => Some(Permission::Uploads),
        wire::Permission::Unknown => None,
    }
}

impl From<Access> for wire::Access {
    fn from(access: Access) -> Self {
        match access {
            Access::Granted => Self::Granted,
            Access::ConsentMissing => Self::ConsentMissing,
            Access::AdminApproval => Self::AdminApproval,
            Access::NotRegistered => Self::NotRegistered,
            Access::Blocked => Self::Blocked,
            Access::Personal => Self::Personal,
        }
    }
}

impl From<SitesAccess> for wire::PermissionAccess {
    fn from(access: SitesAccess) -> Self {
        Self {
            access: access.access.into(),
            own_client: access.own_client,
            consent_address: access.consent_address,
            details: access.details,
        }
    }
}

impl From<FoundSite> for wire::FoundSite {
    fn from(site: FoundSite) -> Self {
        Self {
            id: site.id,
            name: site.name,
            address: site.address,
        }
    }
}

impl From<FoundLibrary> for wire::FoundLibrary {
    fn from(library: FoundLibrary) -> Self {
        Self {
            drive: library.drive,
            name: library.name,
            address: library.address,
            added: library
                .added
                .map(|Added { library, path }| wire::LibraryHere { library, path }),
            also_with: Some(library.also_with).filter(|names| !names.is_empty()),
        }
    }
}

impl From<LibraryShortcut> for wire::LibraryShortcut {
    fn from(shortcut: LibraryShortcut) -> Self {
        Self {
            item: shortcut.item,
            name: shortcut.name,
            library: shortcut.library.into(),
            site: shortcut.site,
            folder: shortcut.folder,
        }
    }
}

/// `error` as a part of the answer, `now` being the time in seconds since 1970.
///
/// # Errors
///
/// The refusal of the question itself.
fn trouble(error: SitesError, now: i64) -> Result<wire::SitesTrouble, DaemonError> {
    let bare = wire::SitesTrouble::new;
    Ok(match error {
        SitesError::Refused(refusal) => return Err(refusal),
        SitesError::Permission(access) => wire::SitesTrouble {
            permission: Some((*access).into()),
            ..bare(wire::SitesReason::Permission)
        },
        SitesError::NotSignedIn => bare(wire::SitesReason::NotSignedIn),
        SitesError::Offline => bare(wire::SitesReason::Offline),
        SitesError::Throttled(wait) => wire::SitesTrouble {
            retry_at: wait.map(|wait| after(now, wait)),
            ..bare(wire::SitesReason::Throttled)
        },
        SitesError::NoAnswer(details) => wire::SitesTrouble {
            details: Some(details),
            ..bare(wire::SitesReason::NoAnswer)
        },
        SitesError::Replaced => bare(wire::SitesReason::Replaced),
    })
}

/// `wait` after `now`, never too early by the part of a second that is cut off.
fn after(now: i64, wait: Duration) -> i64 {
    let part = u64::from(wait.subsec_nanos() > 0);
    let seconds = wait.as_secs().saturating_add(part);
    now.saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
}

/// `result` as an answer: `known` of what there is, or `failed` of what is in the way.
fn answer<T, A>(
    result: Result<T, SitesError>,
    known: impl FnOnce(T) -> A,
    failed: impl FnOnce(Option<wire::SitesTrouble>) -> A,
) -> Result<A, DaemonError> {
    match result {
        Ok(value) => Ok(known(value)),
        Err(error) => Ok(failed(Some(trouble(error, crate::unix_now())?))),
    }
}

pub(crate) fn access(
    result: Result<SitesAccess, SitesError>,
) -> Result<wire::SitesAccessAnswer, DaemonError> {
    answer(
        result,
        |access| wire::SitesAccessAnswer {
            access: Some(access.into()),
            trouble: None,
        },
        |trouble| wire::SitesAccessAnswer {
            access: None,
            trouble,
        },
    )
}

pub(crate) fn sites(result: Result<Sites, SitesError>) -> Result<wire::SitePage, DaemonError> {
    answer(
        result,
        |page| wire::SitePage {
            sites: page.sites.into_iter().map(Into::into).collect(),
            next: page.next,
            trouble: None,
        },
        |trouble| wire::SitePage {
            trouble,
            ..wire::SitePage::default()
        },
    )
}

pub(crate) fn libraries(
    result: Result<Libraries, SitesError>,
) -> Result<wire::SiteLibraryPage, DaemonError> {
    answer(
        result,
        |page| wire::SiteLibraryPage {
            libraries: page.libraries.into_iter().map(Into::into).collect(),
            next: page.next,
            trouble: None,
        },
        |trouble| wire::SiteLibraryPage {
            trouble,
            ..wire::SiteLibraryPage::default()
        },
    )
}

pub(crate) fn address(
    result: Result<AddressLeadsTo, SitesError>,
) -> Result<wire::AddressAnswer, DaemonError> {
    let bare = wire::AddressAnswer::new;
    answer(
        result,
        |leads_to| match leads_to {
            AddressLeadsTo::Library {
                library,
                site,
                folder,
            } => wire::AddressAnswer {
                library: Some(library.into()),
                site_name: site,
                folder: folder.map(|FoundFolder { id, name, path }| wire::AddressFolder {
                    id,
                    name,
                    path,
                }),
                ..bare(wire::AddressLeadsTo::Library)
            },
            AddressLeadsTo::Site(site) => wire::AddressAnswer {
                site: Some(site.into()),
                ..bare(wire::AddressLeadsTo::Site)
            },
            AddressLeadsTo::SiteNeedsPermission => bare(wire::AddressLeadsTo::SiteNeedsPermission),
            AddressLeadsTo::NotSharePoint => bare(wire::AddressLeadsTo::NotSharepoint),
            AddressLeadsTo::SomethingElse => bare(wire::AddressLeadsTo::SomethingElse),
            AddressLeadsTo::NoAccess => bare(wire::AddressLeadsTo::NoAccess),
            AddressLeadsTo::Nothing => bare(wire::AddressLeadsTo::Nothing),
        },
        |trouble| wire::AddressAnswer {
            trouble,
            ..wire::AddressAnswer::default()
        },
    )
}

pub(crate) fn shortcuts(
    result: Result<Vec<LibraryShortcut>, SitesError>,
) -> Result<wire::LibraryShortcuts, DaemonError> {
    answer(
        result,
        |shortcuts| wire::LibraryShortcuts {
            shortcuts: shortcuts.into_iter().map(Into::into).collect(),
            trouble: None,
        },
        |trouble| wire::LibraryShortcuts {
            trouble,
            ..wire::LibraryShortcuts::default()
        },
    )
}

pub(crate) fn added(
    result: Result<AddedLibrary, SitesError>,
) -> Result<wire::AddLibraryAnswer, DaemonError> {
    answer(
        result,
        |added| {
            let (result, library) = match added {
                AddedLibrary::New(id) => (wire::AddResult::Added, Some(id)),
                AddedLibrary::Already(id) => (wire::AddResult::AlreadyAdded, Some(id)),
                AddedLibrary::NoAccess => (wire::AddResult::NoAccess, None),
                AddedLibrary::Nothing => (wire::AddResult::Nothing, None),
            };
            wire::AddLibraryAnswer {
                result: Some(result),
                library,
                trouble: None,
            }
        },
        |trouble| wire::AddLibraryAnswer {
            trouble,
            ..wire::AddLibraryAnswer::default()
        },
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    fn refused() -> SitesAccess {
        SitesAccess {
            access: Access::AdminApproval,
            own_client: true,
            consent_address: Some("https://login.microsoftonline.com/x".to_owned()),
            details: Some("AADSTS90094".to_owned()),
        }
    }

    fn found() -> FoundLibrary {
        FoundLibrary {
            drive: "b!abc".to_owned(),
            name: "Documents".to_owned(),
            address: None,
            added: Some(Added {
                library: "1".to_owned(),
                path: None,
            }),
            also_with: Vec::new(),
        }
    }

    #[test]
    fn a_trouble_is_an_answer_and_a_refusal_an_error() {
        let said = |error| trouble(error, 100).unwrap();
        let reasons = [
            (SitesError::NotSignedIn, wire::SitesReason::NotSignedIn),
            (SitesError::Offline, wire::SitesReason::Offline),
            (SitesError::Throttled(None), wire::SitesReason::Throttled),
            (SitesError::Replaced, wire::SitesReason::Replaced),
        ];
        for (error, reason) in reasons {
            assert_eq!(said(error), wire::SitesTrouble::new(reason));
        }
        let wait = SitesError::Throttled(Some(Duration::from_millis(2500)));
        assert_eq!(said(wait).retry_at, Some(103));
        let forever = SitesError::Throttled(Some(Duration::MAX));
        assert_eq!(said(forever).retry_at, Some(i64::MAX));
        let odd = said(SitesError::NoAnswer("HTTP 500".to_owned()));
        assert_eq!(odd.details.as_deref(), Some("HTTP 500"));
        let permission = said(SitesError::Permission(Box::new(refused())));
        let permission = permission.permission.unwrap();
        assert_eq!(permission.access, wire::Access::AdminApproval);
        assert!(permission.own_client && permission.consent_address.is_some());

        let refusal = DaemonError::InvalidArgument("x".to_owned());
        let refused = SitesError::Refused(refusal.clone());
        assert_eq!(sites(Err(refused.clone())), Err(refusal.clone()));
        assert_eq!(added(Err(refused)), Err(refusal));
        let page = libraries(Err(SitesError::Offline)).unwrap();
        assert!(page.libraries.is_empty() && page.trouble.is_some());
    }

    #[test]
    fn an_address_says_what_it_leads_to_and_nothing_else() {
        let library = address(Ok(AddressLeadsTo::Library {
            library: found(),
            site: Some("Marketing".to_owned()),
            folder: Some(FoundFolder {
                id: "01A".to_owned(),
                name: Some("Plans".to_owned()),
                path: None,
            }),
        }))
        .unwrap();
        assert_eq!(library.leads_to, Some(wire::AddressLeadsTo::Library));
        assert_eq!(library.site_name.as_deref(), Some("Marketing"));
        assert_eq!(library.folder.unwrap().id, "01A");
        let there = library.library.unwrap();
        assert_eq!(there.added.unwrap().library, "1");
        // Nobody else has it: no empty list.
        assert_eq!(there.also_with, None);
        assert_eq!((library.site, library.trouble), (None, None));

        let site = FoundSite {
            id: "s".to_owned(),
            name: "Marketing".to_owned(),
            address: None,
        };
        let site = address(Ok(AddressLeadsTo::Site(site))).unwrap();
        assert_eq!(site.site.unwrap().id, "s");
        for (leads_to, said) in [
            (
                AddressLeadsTo::SiteNeedsPermission,
                wire::AddressLeadsTo::SiteNeedsPermission,
            ),
            (
                AddressLeadsTo::NotSharePoint,
                wire::AddressLeadsTo::NotSharepoint,
            ),
            (
                AddressLeadsTo::SomethingElse,
                wire::AddressLeadsTo::SomethingElse,
            ),
            (AddressLeadsTo::NoAccess, wire::AddressLeadsTo::NoAccess),
            (AddressLeadsTo::Nothing, wire::AddressLeadsTo::Nothing),
        ] {
            assert_eq!(address(Ok(leads_to)), Ok(wire::AddressAnswer::new(said)));
        }
        let offline = address(Err(SitesError::Offline)).unwrap();
        assert_eq!(offline.leads_to, None);
    }

    #[test]
    fn what_came_of_adding_has_the_id_where_there_is_one() {
        for (came, result, library) in [
            (
                AddedLibrary::New("1".to_owned()),
                wire::AddResult::Added,
                Some("1"),
            ),
            (
                AddedLibrary::Already("2".to_owned()),
                wire::AddResult::AlreadyAdded,
                Some("2"),
            ),
            (AddedLibrary::NoAccess, wire::AddResult::NoAccess, None),
            (AddedLibrary::Nothing, wire::AddResult::Nothing, None),
        ] {
            let answer = added(Ok(came)).unwrap();
            assert_eq!(answer.result, Some(result));
            assert_eq!(answer.library.as_deref(), library);
        }
    }

    /// Both sides call the same things read-only.
    #[test]
    fn a_library_is_read_only_on_both_sides_or_on_none() {
        for writing in [
            Writing::NotKnown,
            Writing::Possible,
            Writing::CheckOut,
            Writing::RequiredColumns,
            Writing::Approval,
            Writing::Protected,
            Writing::Refused,
        ] {
            let said = wire::Writing::from(writing);
            assert_eq!(said.is_read_only(), writing.is_read_only(), "{writing:?}");
        }
    }
}

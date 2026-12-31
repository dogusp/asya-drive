//! Looking for `SharePoint` sites and their libraries with the work test account. Reading only; counts and
//! kinds of answers are printed, never a name or an address of the organisation's.

use asya_drive_onedrive::{
    AccountKind, BrowserSignInOptions, DeltaAnswer, DeltaFrom, Error, Found, Graph, LibrariesFrom,
    Session, SharePointAddress, SitesFrom, SitesProblem,
};

use crate::sign_in::{client, live_account, store_refresh_token, stored_identity, stored_session};
use crate::told::told;
use crate::{Live, is_same};

/// The work test account's Graph; `None`, with a note, for the other account.
fn at_work() -> Result<Option<Graph>, String> {
    match live_account()? {
        None => Ok(None),
        Some(AccountKind::Personal) => {
            eprintln!("personal accounts have no sites: not run");
            Ok(None)
        }
        Some(kind) => {
            let (session, _, _) = stored_session(kind)?;
            Ok(Some(Graph::new(session)))
        }
    }
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, the work test account and a person at the browser"]
async fn live_browser_sign_in_for_sites() -> Live {
    let Some(kind @ AccountKind::WorkOrSchool) = live_account()? else {
        return Ok(());
    };
    let stored = stored_identity(kind)?;
    let attempt = client()
        .start_browser_sign_in_for_sites(&BrowserSignInOptions {
            login_hint: Some(stored.email().to_owned()),
        })
        .await
        .map_err(|error| told(&error))?;
    eprintln!(
        "Open this address and agree to it with the work test account:\n{}",
        attempt.sign_in_url().as_str()
    );
    let tokens = attempt.finish().await.map_err(|error| told(&error))?;
    let refresh = tokens.refresh_token().clone();
    let graph = Graph::new(Session::new(tokens, move |token| {
        store_refresh_token(kind, token);
    }));
    let now = graph.account_identity().await;
    is_same(&stored, &now.map_err(|error| told(&error))?)?;
    store_refresh_token(kind, &refresh);
    let page = graph.sites_page(SitesFrom::Followed).await;
    let page = page.map_err(|error| told(&error))?;
    eprintln!("followed sites on the first page: {}", page.sites.len());
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the work test account's stored sign-in"]
async fn live_sites_and_their_libraries_are_listed() -> Live {
    let Some(graph) = at_work()? else {
        return Ok(());
    };
    let followed = match graph.sites_page(SitesFrom::Followed).await {
        Ok(page) => page.sites,
        // What Microsoft says to a permission nobody agreed to is one of the things to learn.
        Err(Error::SitesPermission {
            problem: SitesProblem::ConsentMissing,
            details,
        }) => {
            eprintln!("not agreed to: {}", told(&details));
            return Ok(());
        }
        Err(error) => return Err(told(&error)),
    };
    let found = graph.sites_page(SitesFrom::Search("a")).await;
    let found = found.map_err(|error| told(&error))?.sites;
    eprintln!("followed: {}, found: {}", followed.len(), found.len());
    for site in followed.iter().chain(&found).take(5) {
        let page = graph.libraries_page(LibrariesFrom::Site(&site.id)).await;
        let page = page.map_err(|error| told(&error))?;
        eprintln!("libraries: {}", page.libraries.len());
        let address = site.address.as_deref().map(SharePointAddress::parse);
        if let Some(Ok(address)) = address {
            // A site below another one is found as its parent.
            match graph.site_at(&address).await {
                Ok(Found::There(at)) => eprintln!("by its address: the same: {}", at.id == site.id),
                other => return Err(format!("a site by its address: {}", told(&other))),
            }
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, ASYA_DRIVE_LIVE_LIBRARY and the work test account's stored sign-in"]
async fn live_a_library_is_found_by_its_address_and_has_a_delta() -> Live {
    let Some(graph) = at_work()? else {
        return Ok(());
    };
    let Ok(text) = std::env::var("ASYA_DRIVE_LIVE_LIBRARY") else {
        eprintln!("ASYA_DRIVE_LIVE_LIBRARY is not set: not run");
        return Ok(());
    };
    let address = SharePointAddress::parse(&text).map_err(|problem| problem.to_string())?;
    let library = match graph.library_at(&address).await {
        Ok(Found::There(library)) => library,
        other => return Err(format!("the library: {}", told(&other))),
    };
    // With the ordinary permission alone.
    match graph.delta_page(&library.drive, DeltaFrom::Start).await {
        Ok(DeltaAnswer::Page(page)) => {
            eprintln!("items on the first page: {}", page.items.len());
            Ok(())
        }
        other => Err(format!("its delta: {}", told(&other))),
    }
}

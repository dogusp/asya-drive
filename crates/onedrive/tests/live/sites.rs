//! `SharePoint` with the work test account: signing in again for its two permissions, and looking for sites
//! and their libraries. Reading only; counts and kinds of answers are printed, never a name or an
//! address of the organisation's.

use asya_drive_onedrive::{
    AccountIdentity, AccountKind, BrowserSignIn, BrowserSignInOptions, DeltaAnswer, DeltaFrom,
    Error, Found, Graph, LibrariesFrom, RequiredColumns, Session, SharePointAddress, SitesFrom,
    SitesProblem,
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
        .start_browser_sign_in_for_sites(&hint(&stored))
        .await
        .map_err(|error| told(&error))?;
    let graph = finished(kind, &stored, attempt).await?;
    let page = graph.sites_page(SitesFrom::Followed).await;
    let page = page.map_err(|error| told(&error))?;
    eprintln!("followed sites on the first page: {}", page.sites.len());
    Ok(())
}

/// Whether Microsoft takes one request for the permissions of two resources, `SharePoint`'s named by its
/// application id. That the permission opens an upload address is then told by
/// `writing::live_an_upload_address_without_tempauth_opens_with_sharepoints_token`.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, the work test account and a person at the browser"]
async fn live_browser_sign_in_for_uploads() -> Live {
    let Some(kind @ AccountKind::WorkOrSchool) = live_account()? else {
        return Ok(());
    };
    let stored = stored_identity(kind)?;
    let attempt = client()
        .start_browser_sign_in_for_uploads(&hint(&stored))
        .await
        .map_err(|error| told(&error))?;
    finished(kind, &stored, attempt).await?;
    Ok(())
}

/// Whether Microsoft puts the permission for sites into the ordinary token once it was agreed to. Nothing relies
/// on the answer: it is printed for ARCHITECTURE's list, and either one is good.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the work test account's stored sign-in"]
async fn live_whether_the_ordinary_token_has_the_permission_for_sites() -> Live {
    use base64::Engine as _;
    let Some(graph) = at_work()? else {
        return Ok(());
    };
    let token = graph.session().access_token().await;
    let token = token.map_err(|error| told(&error))?;
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let claims = token.expose_secret().split('.').nth(1);
    let claims = claims.and_then(|claims| engine.decode(claims).ok());
    let claims =
        claims.and_then(|claims| serde_json::from_slice::<serde_json::Value>(&claims).ok());
    let scopes = claims.as_ref().and_then(|claims| claims["scp"].as_str());
    match scopes {
        Some(scopes) => {
            let has = scopes.split(' ').any(|scope| scope == "Sites.Read.All");
            eprintln!("the ordinary token has the permission for sites: {has}");
        }
        None => eprintln!("the ordinary token cannot be read"),
    }
    Ok(())
}

fn hint(stored: &AccountIdentity) -> BrowserSignInOptions {
    BrowserSignInOptions {
        login_hint: Some(stored.email().to_owned()),
    }
}

/// Waits for the person at the browser and stores the sign-in when it is the same account's.
async fn finished(
    kind: AccountKind,
    stored: &AccountIdentity,
    attempt: BrowserSignIn,
) -> Result<Graph, String> {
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
    is_same(stored, &now.map_err(|error| told(&error))?)?;
    store_refresh_token(kind, &refresh);
    Ok(graph)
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
        Ok(Found::There(place)) => {
            // For the address of a folder it has to be one, and of the library itself none.
            let folder = place.folder.as_ref();
            let depth = folder.map(|folder| folder.path.as_ref().map(Vec::len));
            eprintln!("in a folder: {}, how deep: {depth:?}", folder.is_some());
            place.library
        }
        other => return Err(format!("the library: {}", told(&other))),
    };
    let required = graph.required_columns(&library.drive).await;
    match required.map_err(|error| told(&error))? {
        RequiredColumns::Required(names) => eprintln!("required columns: {}", names.len()),
        other => eprintln!("required columns: {}", told(&other)),
    }
    // With the ordinary permission alone.
    match graph.delta_page(&library.drive, DeltaFrom::Start).await {
        Ok(DeltaAnswer::Page(page)) => {
            eprintln!("items on the first page: {}", page.items.len());
            Ok(())
        }
        other => Err(format!("its delta: {}", told(&other))),
    }
}

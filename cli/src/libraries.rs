//! `SharePoint` libraries at the command line (DESIGN §22.13): finding one, syncing it, ending that, and how the
//! libraries here stand among the accounts.
//!
//! A library has an id that the background service takes wherever it takes an account's, so every command that takes
//! an ACCOUNT takes a library too: [`places`] lists both as entries of one kind. What is about a sign-in asks for the
//! accounts alone.

use std::{
    io::{self, IsTerminal as _},
    time::Duration,
};

use asya_drive_ipc::{
    DaemonClient, DaemonError, Error as IpcError,
    types::{
        Access, AccountKind, AccountState, AccountSummary, AddResult, AddressFolder,
        AddressLeadsTo, FoundLibrary, FoundSite, LibrarySummary, PROVIDER_ONEDRIVE, SitesReason,
        SitesTrouble, StartFolder, TreeProblem, library_name,
    },
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::{AddLibrary, Look, Setup, StopLibrary, is_address},
    decide::{consent, refused},
    files,
    run::{Failure, locate, note, now, patiently, pick, print, whole_folder},
    service::{PROVIDER_LIBRARY, Place, Service},
    show,
    sync::{self, account_json, is_meant, tell, with_folder},
    words,
};

/// The most sites that are listed: whoever does not find theirs among these adds a word.
const SITES_SHOWN: usize = 500;

/// The most libraries of a site that are listed. Those that are left have their addresses in the browser.
const LIBRARIES_SHOWN: usize = 500;

/// How many sites or libraries an error names.
const NAMED_MAX: usize = 20;

/// The most pages that are asked for. Microsoft may send some with little on them or nothing, and nobody promises that
/// they come to an end.
const PAGES_MAX: usize = 50;

/// How often it is looked whether a library is listed, and how often in a row nothing may be reading it.
const LISTING_POLL: Duration = Duration::from_secs(1);
const LISTING_IDLE: u32 = 60;

/// Said before a library is added (DESIGN §22.13).
const FOR_EVERYONE: &str = "What you delete in it is deleted for everyone who uses this site.";

/// The way that needs no permission, for [`Service::say`].
const WITHOUT: &str = "Without it, <run add-library ADDRESS> takes the address of a library.";

/// The libraries here; none with a service from before there were any.
pub(crate) async fn list(daemon: &DaemonClient) -> Result<Vec<LibrarySummary>, IpcError> {
    match daemon.list_libraries().await {
        Err(IpcError::NotSupported(_)) => Ok(Vec::new()),
        answer => answer,
    }
}

/// `libraries` as entries like those of `accounts`, in the same order: with their own id and name and the address of
/// their account. Of two with the same name each has its account's before it.
pub(crate) fn as_accounts(
    libraries: &[LibrarySummary],
    accounts: &[AccountSummary],
) -> Vec<AccountSummary> {
    let names: Vec<String> = libraries.iter().map(LibrarySummary::name).collect();
    let is_taken = |name: &str| {
        let name = name.to_lowercase();
        names
            .iter()
            .filter(|one| one.to_lowercase() == name)
            .count()
            > 1
    };
    let entry = |(library, name): (&LibrarySummary, &String)| {
        let account = accounts.iter().find(|one| one.id == library.account);
        AccountSummary {
            id: library.id.clone(),
            name: match account {
                Some(account) if is_taken(name) => format!("{}/{name}", account.name),
                _ => name.clone(),
            },
            provider: PROVIDER_LIBRARY.to_owned(),
            kind: AccountKind::Work,
            email: account.map_or_else(String::new, |account| account.email.clone()),
            state: library.state,
            setup_finished: library.setup_finished,
        }
    };
    libraries.iter().zip(&names).map(entry).collect()
}

/// The accounts and after them the libraries: everything a command that takes an ACCOUNT can be about.
pub(crate) async fn places(daemon: &DaemonClient) -> Result<Vec<AccountSummary>, IpcError> {
    let mut places = daemon.list_accounts().await?;
    let libraries = as_accounts(&list(daemon).await?, &places);
    places.extend(libraries);
    Ok(places)
}

/// What `status` says of `library`, which is `place` among the accounts: its text, or its JSON.
pub(crate) async fn status(
    daemon: &DaemonClient,
    library: &LibrarySummary,
    place: &Place<'_>,
    as_json: bool,
) -> Result<(String, Value), IpcError> {
    let (mut text, mut json) = sync::one_status(daemon, place, as_json).await?;
    let details = daemon.library_details(&library.id).await?;
    if as_json {
        json["account"] = json!(library.account);
        json["site"] = json!(library.site);
        json["library"] = json!(library.library);
        json["address"] = json!(details.address);
        json["read_only"] = json!(details.writing.is_read_only());
        json["writing"] = json!(details.writing);
        return Ok((text, json));
    }
    if let Some(line) = words::read_only(details.writing) {
        text.push_str("  ");
        text.push_str(&line);
        text.push('\n');
    }
    Ok((text, json))
}

/// Whether `account` can have libraries: those of an organisation at Microsoft can.
fn has_sites(account: &AccountSummary) -> bool {
    account.provider == PROVIDER_ONEDRIVE && account.kind != AccountKind::Personal
}

/// The account `wanted` names; without a name the only one that can have libraries.
fn account_for<'a>(
    accounts: &'a [AccountSummary],
    wanted: Option<&str>,
) -> Result<Place<'a>, Failure> {
    const ONLY_WORK: &str = "SharePoint libraries come with a work or school account of OneDrive";
    if wanted.is_some() {
        let account = pick(accounts, wanted)?;
        if has_sites(&account) {
            return Ok(account);
        }
        return Err(refused(format!(
            "{ONLY_WORK}, and \"{}\" is none",
            escape(&account.name)
        )));
    }
    let able: Vec<AccountSummary> = accounts
        .iter()
        .filter(|one| has_sites(one))
        .cloned()
        .collect();
    if able.is_empty() && !accounts.is_empty() {
        return Err(refused(format!("{ONLY_WORK}, and there is none yet")));
    }
    // By its id among all: what is printed has to name it when there are others.
    let id = pick(&able, None)?.id.clone();
    pick(accounts, Some(&id))
}

/// The account a [`Look`] is about, and what it looks for: a single name is an account's if one is called so.
fn meant<'a>(
    accounts: &'a [AccountSummary],
    look: &Look,
) -> Result<(Place<'a>, Option<String>), Failure> {
    let first = look.first.as_deref();
    if first.is_some()
        && look.second.is_none()
        && matches!(pick(accounts, first), Err(Failure::NotFound(_)))
    {
        return Ok((account_for(accounts, None)?, look.first.clone()));
    }
    Ok((account_for(accounts, first)?, look.second.clone()))
}

/// What helps where Asya Drive may not look for sites.
fn permission_text(
    access: Access,
    own_client: bool,
    consent_address: Option<&str>,
    service: Service,
) -> String {
    let text = match access {
        Access::ConsentMissing => {
            "Microsoft wants your permission before Asya Drive may look for sites. <run sign-in --allow sites> \
             asks for it, once. Microsoft's page says that Asya Drive can read all sites you can open; Asya Drive \
             uses that only to list sites and find them by name."
        }
        Access::AdminApproval => {
            "Your organisation has to approve looking for sites (the permission Sites.Read.All, delegated)."
        }
        Access::NotRegistered if own_client => {
            "This account's client ID can't look for sites. Add the permission Sites.Read.All (delegated) to it \
             in the Microsoft Entra admin center."
        }
        Access::Blocked => {
            "Your organisation doesn't allow looking for sites. Your administrator can tell you why."
        }
        Access::Personal => {
            return "SharePoint libraries come with a work or school account of OneDrive."
                .to_owned();
        }
        Access::Granted | Access::NotRegistered | Access::Unknown => {
            "Looking for sites isn't possible now."
        }
    };
    let send = consent_address.filter(|_| access == Access::AdminApproval);
    let send = send.map_or_else(String::new, |address| {
        format!(
            " Your administrator can do that here: {} .",
            escape(address)
        )
    });
    format!("{}{send} {}", service.say(text), service.say(WITHOUT))
}

/// What Microsoft said, wherever the answer has it.
fn details_of(trouble: &SitesTrouble) -> Option<&str> {
    let permission = trouble.permission.as_ref();
    let of_permission = permission.and_then(|access| access.details.as_deref());
    trouble.details.as_deref().or(of_permission)
}

/// Why a question about sites has no answer, for `account`.
fn trouble_text(trouble: &SitesTrouble, account: &Place<'_>, now: i64) -> String {
    let service = account.service();
    let mut text = match trouble.reason {
        SitesReason::Permission => trouble.permission.as_ref().map_or_else(
            || permission_text(Access::Unknown, false, None, service),
            |access| {
                let address = access.consent_address.as_deref();
                permission_text(access.access, access.own_client, address, service)
            },
        ),
        SitesReason::NotSignedIn => format!(
            "Asya Drive isn't signed in to \"{}\"; {}",
            escape(&account.name),
            service.say("<run status> says why.")
        ),
        SitesReason::Offline => {
            "Microsoft can't be reached. Connect to the internet and try again.".to_owned()
        }
        SitesReason::Throttled => trouble.retry_at.map_or_else(
            || "Microsoft asked Asya Drive to slow down. Try again in a minute.".to_owned(),
            |at| {
                let wait = show::wait(at, now);
                format!("Microsoft asked Asya Drive to slow down. Try again {wait}.")
            },
        ),
        SitesReason::NoAnswer => "Microsoft didn't answer. Try again in a minute.".to_owned(),
        SitesReason::Replaced | SitesReason::Unknown => {
            "The question was not answered. Try again.".to_owned()
        }
    };
    if let Some(details) = details_of(trouble) {
        text.push_str("\nDetails: ");
        text.push_str(&escape(details));
    }
    text
}

fn trouble_json(trouble: &SitesTrouble) -> Value {
    let permission = trouble.permission.as_ref();
    json!({
        "reason": trouble.reason,
        "access": permission.map(|access| access.access),
        "own_client": permission.map(|access| access.own_client),
        "consent_address": permission.and_then(|access| access.consent_address.as_deref()),
        "retry_at": trouble.retry_at,
        "details": details_of(trouble),
    })
}

/// Why there is nothing to show or to add.
enum NoAnswer {
    /// The service could not find out.
    Trouble(Box<SitesTrouble>),
    /// Everything else.
    Failure(Failure),
}

impl From<Failure> for NoAnswer {
    fn from(failure: Failure) -> Self {
        Self::Failure(failure)
    }
}

impl From<IpcError> for NoAnswer {
    fn from(error: IpcError) -> Self {
        Self::Failure(error.into())
    }
}

impl NoAnswer {
    /// The failure to end with. With `as_json` the output gets what a script can tell apart, `result` being the word
    /// for a command that changes something.
    fn told(
        self,
        account: &Place<'_>,
        result: Option<&str>,
        as_json: bool,
    ) -> Result<Failure, Failure> {
        let (trouble, failure) = match self {
            Self::Trouble(trouble) => {
                let failure = refused(trouble_text(&trouble, account, now()));
                (Some(trouble), failure)
            }
            Self::Failure(failure) => (None, failure),
        };
        if as_json && (trouble.is_some() || result.is_some()) {
            print(&show::json(&json!({
                "account": account_json(account),
                "result": result,
                "trouble": trouble.as_deref().map(trouble_json),
            })))?;
        }
        Ok(failure)
    }
}

/// `trouble` as the failure it is, when there is one.
fn no_trouble(trouble: Option<SitesTrouble>) -> Result<(), NoAnswer> {
    trouble.map_or(Ok(()), |trouble| Err(NoAnswer::Trouble(Box::new(trouble))))
}

/// All that `page` gives, page after page with what the one before said of the next, and whether there is more than
/// these: it ends after `most` entries, or [`PAGES_MAX`] pages.
async fn all_pages<T>(
    most: usize,
    page: impl AsyncFn(Option<String>) -> Result<(Vec<T>, Option<String>), NoAnswer>,
) -> Result<(Vec<T>, bool), NoAnswer> {
    let mut all: Vec<T> = Vec::new();
    let mut next: Option<String> = None;
    for _ in 0..PAGES_MAX {
        let (entries, after) = page(next).await?;
        all.extend(entries);
        next = after;
        if next.is_none() || all.len() >= most {
            break;
        }
    }
    let more = next.is_some() || all.len() > most;
    all.truncate(most);
    Ok((all, more))
}

/// The sites that match `words`, or those the user follows, and whether there are more than these.
async fn find(
    daemon: &DaemonClient,
    account: &Place<'_>,
    words: &str,
) -> Result<(Vec<FoundSite>, bool), NoAnswer> {
    all_pages(SITES_SHOWN, async |next| {
        let page = daemon
            .find_sites(&account.id, words, next.as_deref())
            .await?;
        no_trouble(page.trouble)?;
        Ok::<_, NoAnswer>((page.sites, page.next))
    })
    .await
}

/// The libraries of the site with this id, and whether there are more than these.
async fn of_site(
    daemon: &DaemonClient,
    account: &Place<'_>,
    site: &str,
) -> Result<(Vec<FoundLibrary>, bool), NoAnswer> {
    all_pages(LIBRARIES_SHOWN, async |next| {
        let page = daemon
            .site_libraries(&account.id, site, next.as_deref())
            .await?;
        no_trouble(page.trouble)?;
        Ok::<_, NoAnswer>((page.libraries, page.next))
    })
    .await
}

/// A name with what is said below it, indented. The lines are safe for a terminal already.
fn entry(name: &str, lines: impl IntoIterator<Item = String>) -> String {
    let mut text = format!("{}\n", escape(name));
    for line in lines {
        text.push_str("  ");
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// Lists the sites the user follows, or those with some words in their name.
pub(crate) async fn sites(daemon: &DaemonClient, asked: &Look) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let (account, words) = meant(&accounts, asked)?;
    let service = account.service();
    let words = words.unwrap_or_default();
    let (sites, more) = match find(daemon, &account, words.trim()).await {
        Ok(found) => found,
        Err(why) => return Err(why.told(&account, None, asked.json)?),
    };
    if asked.json {
        let sites: Vec<Value> = sites
            .iter()
            .map(|site| json!({ "id": site.id, "name": site.name, "address": site.address }))
            .collect();
        print(&show::json(&json!({
            "account": account_json(&account),
            "sites": sites,
            "more": more,
        })))?;
        return Ok(());
    }
    let text: String = sites
        .iter()
        .map(|site| {
            let address = site.address.as_deref().map(escape);
            let id = format!("id {}", escape(&site.id));
            entry(&site.name, address.into_iter().chain([id]))
        })
        .collect();
    print(&text)?;
    match (sites.is_empty(), words.trim()) {
        _ if more => note("There are more. Another word in the name finds fewer."),
        (true, "") => note(&service.say(
            "No followed sites here. Find one with <run sites WORDS>, or sync a library by its address with <run \
             add-library ADDRESS>.",
        )),
        (true, words) => note(&format!(
            "No site matches \"{}\". Only sites that {} can open are found. {}",
            escape(words),
            escape(&account.email),
            service.say(
                "Try another word, or give the address of the library: <run add-library ADDRESS>."
            )
        )),
        (false, _) => note(&service.say("<run libraries SITE> lists what a site has.")),
    }
    Ok(())
}

/// Lists the libraries here, or with a site those of the site.
pub(crate) async fn libraries(daemon: &DaemonClient, asked: &Look) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let of_account = match (&asked.first, &asked.second) {
        (None, _) => Some(None),
        (Some(name), None) => match pick(&accounts, Some(name)) {
            Ok(account) => Some(Some(account)),
            // It is the site's then.
            Err(Failure::NotFound(_)) => None,
            Err(several) => return Err(several),
        },
        (Some(_), Some(_)) => None,
    };
    if let Some(account) = of_account {
        return synced_here(daemon, &accounts, account.as_deref(), asked.json).await;
    }
    let (account, site) = meant(&accounts, asked)?;
    let found = libraries_at(daemon, &account, &site.unwrap_or_default()).await;
    let (site, libraries, more) = match found {
        Ok(found) => found,
        Err(why) => return Err(why.told(&account, None, asked.json)?),
    };
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(&account),
            "site": site,
            "libraries": libraries.iter().map(found_json).collect::<Vec<_>>(),
            "more": more,
        })))?;
        return Ok(());
    }
    print(&libraries.iter().map(found_text).collect::<String>())?;
    if libraries.is_empty() {
        if !more {
            note("This site has no library you can see.");
        }
    } else {
        note(
            &account
                .service()
                .say("<run add-library ADDRESS> syncs one."),
        );
    }
    if more {
        note("There are more. Open the site in your browser for the others' addresses.");
    }
    Ok(())
}

fn found_json(library: &FoundLibrary) -> Value {
    json!({
        "drive": library.drive,
        "name": library.name,
        "address": library.address,
        "added": library.added.as_ref().map(|here| {
            json!({ "id": here.library, "folder": here.path })
        }),
        "also_with": library.also_with,
    })
}

fn found_text(library: &FoundLibrary) -> String {
    let here = library.added.as_ref().map(|here| {
        here.path.as_deref().map_or_else(
            || "added; its setup isn't finished".to_owned(),
            |path| format!("synced in {}", words::here(path)),
        )
    });
    let others = library.also_with.as_deref().unwrap_or_default();
    let others = (!others.is_empty()).then(|| {
        let names: Vec<String> = others.iter().map(|name| escape(name)).collect();
        format!("also synced with {}", names.join(", "))
    });
    let address = library.address.as_deref().map(escape);
    entry(&library.name, [address, here, others].into_iter().flatten())
}

/// Lists the libraries of `account`, or all, that are synced on this computer.
async fn synced_here(
    daemon: &DaemonClient,
    accounts: &[AccountSummary],
    account: Option<&AccountSummary>,
    as_json: bool,
) -> Result<(), Failure> {
    let all = daemon.list_libraries().await?;
    let named = as_accounts(&all, accounts);
    let (mut text, mut entries) = (String::new(), Vec::new());
    for (library, place) in all.iter().zip(&named) {
        if account.is_some_and(|one| one.id != library.account) {
            continue;
        }
        let read = async {
            let details = daemon.library_details(&library.id).await?;
            let path = daemon.account_details(&library.id).await?.path;
            Ok::<_, IpcError>((details, path))
        };
        let (details, path) = match read.await {
            Ok(read) => read,
            // Stopped since the list was made.
            Err(error) if matches!(error.daemon_error(), Some(DaemonError::UnknownAccount(_))) => {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if as_json {
            entries.push(json!({
                "id": library.id,
                "account": library.account,
                "name": place.name,
                "site": library.site,
                "library": library.library,
                "organisation": details.organisation,
                "address": details.address,
                "folder": path,
                "state": library.state,
                "setup_finished": library.setup_finished,
                "read_only": library.read_only,
            }));
            continue;
        }
        let state = show::state(library.state, None, Service::SHAREPOINT);
        let read_only = library
            .read_only
            .then(|| "files are only read here".to_owned());
        let lines = [
            Some(format!("{}, {state}", escape(&place.email))),
            read_only,
            path.map(|path| format!("folder {}", words::here(&path))),
            details.address.as_deref().map(escape),
            Some(format!("id {}", escape(&library.id))),
        ];
        text.push_str(&entry(&place.name, lines.into_iter().flatten()));
    }
    if as_json {
        print(&show::json(&json!({ "libraries": entries })))?;
    } else if text.is_empty() {
        note(
            "No libraries here yet. `asya-drive-cli sites` finds sites, and `asya-drive-cli add-library \
             ADDRESS` syncs a library.",
        );
    } else {
        print(&text)?;
    }
    Ok(())
}

/// What is said of an address that leads to no library.
fn leads_nowhere(leads_to: AddressLeadsTo, account: &Place<'_>) -> Failure {
    let who = escape(&account.email);
    refused(match leads_to {
        AddressLeadsTo::SiteNeedsPermission => account.service().say(
            "this is the address of a site. Open the library in your browser and give the address of that page, \
             or let Asya Drive look for sites: <run sign-in --allow sites>",
        ),
        AddressLeadsTo::NotSharepoint => {
            "this isn't the address of a SharePoint site. Those begin with https:// and have sharepoint.com in \
             them"
                .to_owned()
        }
        AddressLeadsTo::SomethingElse => {
            "this doesn't lead to a library of a site. Asya Drive can't sync what is in somebody else's OneDrive"
                .to_owned()
        }
        AddressLeadsTo::NoAccess => {
            format!("{who} can't open this. Ask somebody who runs the site to let you in")
        }
        AddressLeadsTo::Nothing => format!(
            "Asya Drive found nothing there that {who} can see. Open it in your browser, then give the address \
             of that page"
        ),
        AddressLeadsTo::Library | AddressLeadsTo::Site | AddressLeadsTo::Unknown => {
            "the service answered something this version doesn't know".to_owned()
        }
    })
}

/// What there is at an address.
enum There {
    Library {
        library: FoundLibrary,
        site: Option<String>,
        folder: Option<AddressFolder>,
    },
    Site(FoundSite),
}

async fn look_at(
    daemon: &DaemonClient,
    account: &Place<'_>,
    address: &str,
) -> Result<There, NoAnswer> {
    let answer = daemon.look_at_address(&account.id, address).await?;
    no_trouble(answer.trouble)?;
    match (answer.leads_to, answer.library, answer.site) {
        (Some(AddressLeadsTo::Library), Some(library), _) => Ok(There::Library {
            library,
            site: answer.site_name,
            folder: answer.folder,
        }),
        (Some(AddressLeadsTo::Site), _, Some(site)) => Ok(There::Site(site)),
        (leads_to, ..) => {
            let leads_to = leads_to.unwrap_or(AddressLeadsTo::Unknown);
            Err(leads_nowhere(leads_to, account).into())
        }
    }
}

/// The name of `site`, which was given by its id, its address or its name, its libraries, and whether it has more than
/// these. The name is not known when it was the id.
async fn libraries_at(
    daemon: &DaemonClient,
    account: &Place<'_>,
    site: &str,
) -> Result<(Option<String>, Vec<FoundLibrary>, bool), NoAnswer> {
    let site = site.trim();
    // Graph's ids of sites are a host and two numbers with commas between them. The host is one of SharePoint's, so
    // this comes before the addresses.
    if site.split(',').count() == 3 && !site.contains([' ', '/']) {
        let (libraries, more) = of_site(daemon, account, site).await?;
        return Ok((None, libraries, more));
    }
    if is_address(site) {
        return Ok(match look_at(daemon, account, site).await? {
            There::Library { library, site, .. } => (site, vec![library], false),
            There::Site(site) => {
                let (libraries, more) = of_site(daemon, account, &site.id).await?;
                (Some(site.name), libraries, more)
            }
        });
    }
    let (found, more) = find(daemon, account, site).await?;
    let site = the_one_called(&found, more, site)?;
    let (libraries, more) = of_site(daemon, account, &site.id).await?;
    Ok((Some(site.name.clone()), libraries, more))
}

/// The site called `name`, or the only one that was found for it. With `more` than `found` nobody knows that it is the
/// only one.
fn the_one_called<'a>(
    found: &'a [FoundSite],
    more: bool,
    name: &str,
) -> Result<&'a FoundSite, Failure> {
    let lower = name.to_lowercase();
    let mut candidates: Vec<&FoundSite> = found
        .iter()
        .filter(|site| site.name.to_lowercase() == lower)
        .collect();
    if candidates.is_empty() {
        candidates = found.iter().collect();
    }
    match candidates.as_slice() {
        [] if !more => Err(Failure::NotFound(format!(
            "no account is called \"{}\", and no site matches it; `asya-drive-cli sites WORDS` finds sites",
            escape(name)
        ))),
        [one] if !more => Ok(one),
        several => {
            let is_cut = more || several.len() > NAMED_MAX;
            let mut several: Vec<String> = several
                .iter()
                .take(NAMED_MAX)
                .map(|site| {
                    let which = site.address.as_deref().unwrap_or(&site.id);
                    format!("\"{}\" ({})", escape(&site.name), escape(which))
                })
                .collect();
            if is_cut {
                several.push("and more".to_owned());
            }
            Err(Failure::Usage(format!(
                "several sites match; give the address of one: {}",
                several.join(", ")
            )))
        }
    }
}

/// Adds the library at the address that was given: its id, and whether it was not here before. One that is here and set
/// up is a failure.
async fn put(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &AddLibrary,
) -> Result<(String, bool), NoAnswer> {
    let (library, site, folder) = match look_at(daemon, account, &asked.address).await? {
        There::Library {
            library,
            site,
            folder,
        } => (library, site, folder),
        There::Site(site) => {
            let (libraries, more) = of_site(daemon, account, &site.id).await?;
            (
                the_only(libraries, more, &site.name)?,
                Some(site.name),
                None,
            )
        }
    };
    let name = library_name(site.as_deref(), &library.name);
    if let Some(here) = &library.added {
        let all = list(daemon).await?;
        let known = all.iter().find(|one| one.id == here.library);
        if known.is_some_and(|known| known.setup_finished) {
            let place = here.path.as_deref().map_or_else(String::new, |path| {
                format!(": it is synced in {}", words::here(path))
            });
            let name = escape(&name);
            return Err(refused(format!("\"{name}\" is here already{place}")).into());
        }
        // Its setup goes on where it was left.
        return Ok((here.library.clone(), false));
    }
    let set_up = &asked.setup;
    if !set_up.yes && (set_up.json || !io::stdin().is_terminal()) {
        return Err(refused("nothing was changed; add --yes to go on without being asked").into());
    }
    let about = format!("The library \"{}\". {FOR_EVERYONE}", escape(&name));
    tell(set_up.yes && !set_up.json, &about)?;
    let start = folder.map(|folder| StartFolder {
        id: folder.id,
        name: folder.name,
    });
    let answer = daemon
        .add_library(&account.id, &library.drive, start.as_ref())
        .await?;
    no_trouble(answer.trouble)?;
    let leads_to = match (answer.result, answer.library) {
        (Some(AddResult::Added), Some(id)) => return Ok((id, true)),
        (Some(AddResult::AlreadyAdded), Some(id)) => return Ok((id, false)),
        (Some(AddResult::NoAccess), _) => AddressLeadsTo::NoAccess,
        (Some(AddResult::Nothing), _) => AddressLeadsTo::Nothing,
        _ => AddressLeadsTo::Unknown,
    };
    Err(leads_nowhere(leads_to, account).into())
}

/// The library of a site that has one; of several the user has to say which.
fn the_only(
    mut libraries: Vec<FoundLibrary>,
    more: bool,
    site: &str,
) -> Result<FoundLibrary, Failure> {
    if !more
        && libraries.len() == 1
        && let Some(only) = libraries.pop()
    {
        return Ok(only);
    }
    let site = escape(site);
    if libraries.is_empty() && !more {
        return Err(refused(format!(
            "the site \"{site}\" has no library you can see"
        )));
    }
    let mut several: Vec<String> = libraries
        .iter()
        .take(NAMED_MAX)
        .map(|library| {
            let address = library.address.as_deref();
            let address = address.map_or_else(String::new, |at| format!(" ({})", escape(at)));
            format!("\"{}\"{address}", escape(&library.name))
        })
        .collect();
    if more || libraries.len() > NAMED_MAX {
        several.push("and more".to_owned());
    }
    Err(Failure::Usage(format!(
        "the site \"{site}\" has several libraries; give the address of one: {}",
        several.join(", ")
    )))
}

/// Adds a library and sets it up. When nothing comes of the setup, a library that was added for it goes again: nobody
/// has to clean up after an answer of "no".
pub(crate) async fn add(daemon: &DaemonClient, asked: &AddLibrary) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let account = account_for(&accounts, asked.account.as_deref())?;
    is_meant(&account, asked.setup.signed_in_as.as_deref())?;
    let (id, is_new) = match put(daemon, &account, asked).await {
        Ok(added) => added,
        Err(why) => return Err(why.told(&account, Some("not_added"), asked.setup.json)?),
    };
    let setup = Setup {
        account: Some(id.clone()),
        ..asked.setup.clone()
    };
    let result = sync::setup(daemon, &setup).await;
    if let Err(failure) = &result
        && is_new
        && !failure.is_unclear()
        && let Err(error) = take_back(daemon, &id).await
    {
        let why = Failure::from(error).message().unwrap_or_default();
        note(&format!(
            "The library was added, and couldn't be taken away again: {why}. {}",
            Service::of_library(&id).say("<run stop-library> does it.")
        ));
    }
    result
}

/// Takes the library `id` away again, unless it was set up all the same: in the window, for example. The service decides
/// that, as it can happen at any moment.
async fn take_back(daemon: &DaemonClient, id: &str) -> Result<(), IpcError> {
    match daemon.cancel_library(id).await {
        // Somebody else took it away.
        Err(error) if matches!(error.daemon_error(), Some(DaemonError::UnknownAccount(_))) => {
            Ok(())
        }
        answer => answer.map(drop),
    }
}

/// Leaves out of a library that is set up for the first time what its address did not lead to: with that of a folder,
/// that folder alone is kept (DESIGN §22.5). It waits until the library is listed for that, and for folders that are
/// `named` on the command line.
pub(crate) async fn leave_out(
    daemon: &DaemonClient,
    library: &Place<'_>,
    named: bool,
    excluded: &mut Vec<String>,
) -> Result<(), Failure> {
    if library.state != AccountState::SetupNotFinished {
        return Ok(());
    }
    let start = daemon.library_details(&library.id).await?.starts_with;
    if start.is_none() && !named {
        return Ok(());
    }
    until_listed(daemon, library).await?;
    let Some(start) = start else {
        return Ok(());
    };
    let is_gone = || {
        let name = start.name.as_deref().map_or_else(
            || "the folder of this address".to_owned(),
            |name| format!("\"{}\"", escape(name)),
        );
        Failure::NotFound(format!("{name} isn't in this library any more"))
    };
    let page = patiently(async || {
        daemon
            .list_remote_folders(&library.id, Some(&start.id), None, 1)
            .await
    });
    let path = match page.await {
        Ok(page) => page.path,
        Err(error) if matches!(error.daemon_error(), Some(DaemonError::UnknownFolder(_))) => {
            return Err(is_gone());
        }
        Err(error) => return Err(error.into()),
    };
    let status = daemon.folder_tree_status(&library.id).await?;
    let mut above = locate(daemon, library, &[], &status).await?;
    for name in &path {
        let mut next = None;
        for folder in whole_folder(daemon, &library.id, &above).await?.subfolders {
            if folder.name == *name && next.is_none() {
                next = Some(folder.id);
            } else if !excluded.contains(&folder.id) {
                excluded.push(folder.id);
            }
        }
        above = next.ok_or_else(is_gone)?;
    }
    // It was moved meanwhile: everything beside another folder would be left out.
    if above != start.id {
        return Err(is_gone());
    }
    note(&format!(
        "Only {} is kept on this computer, because the address leads to it. {}",
        show::path(&path),
        library
            .service()
            .say("<run choose --include PATH> takes other folders later.")
    ));
    Ok(())
}

/// Waits until everything in `library` is listed.
async fn until_listed(daemon: &DaemonClient, library: &Place<'_>) -> Result<(), Failure> {
    let mut idle = 0;
    let mut is_told = false;
    loop {
        let status = daemon.folder_tree_status(&library.id).await?;
        if status.complete {
            return Ok(());
        }
        idle = if status.reading { 0 } else { idle + 1 };
        // Microsoft lets everybody wait now and then, and that passes.
        let lasts = |why: &TreeProblem| *why != TreeProblem::Throttled || idle > LISTING_IDLE;
        if let Some(why) = status.problem.filter(lasts) {
            return Err(Failure::NotReady(show::problem(why, Service::SHAREPOINT)));
        }
        if idle > LISTING_IDLE {
            return Err(Failure::NotReady(
                library
                    .service()
                    .say("It isn't being listed now; <run status> shows how it is."),
            ));
        }
        if !is_told {
            note("Listing what's in the library...");
            is_told = true;
        }
        tokio::time::sleep(LISTING_POLL).await;
    }
}

/// What ending a library means for its files, as sentences (DESIGN §22.9): `online` are the files that are online only
/// and their bytes, `waiting` the changes that are not uploaded.
fn what_stops(
    path: Option<&str>,
    online: (u64, Option<u64>),
    waiting: u64,
    service: Service,
) -> Vec<String> {
    let stay = path.map_or_else(String::new, |path| {
        format!(
            " The files on this computer stay in {} as ordinary files, and nothing changes on the site.",
            words::here(path)
        )
    });
    let mut lines = vec![format!("Asya Drive forgets this library.{stay}")];
    let (files, bytes) = online;
    if files > 0 {
        let size = bytes.map_or_else(String::new, |bytes| format!(" ({})", show::size(bytes)));
        let (are, they) = if files == 1 {
            ("is", "It leaves this computer and stays")
        } else {
            ("are", "They leave this computer and stay")
        };
        lines.push(service.say(&format!(
            "{}{size} {are} online only. {they} in the library. <run files --everything> downloads everything \
             first.",
            words::counted(files, "file")
        )));
    }
    if waiting > 0 {
        let (have, they) = if waiting == 1 {
            ("hasn't", "It stays")
        } else {
            ("haven't", "They stay")
        };
        lines.push(format!(
            "{} {have} been uploaded yet. {they} in the folder but won't reach the site.",
            words::counted(waiting, "change")
        ));
    }
    lines
}

/// Ends syncing a library.
pub(crate) async fn stop(daemon: &DaemonClient, asked: &StopLibrary) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let named = as_accounts(&daemon.list_libraries().await?, &accounts);
    let library = match pick(&named, Some(&asked.library)) {
        Err(Failure::NotFound(_)) => {
            return Err(Failure::NotFound(format!(
                "no library is called \"{}\"; `asya-drive-cli libraries` lists them",
                escape(&asked.library)
            )));
        }
        found => &found?,
    };
    let path = daemon.account_details(&library.id).await?.path;
    let result = end(daemon, library, path.as_deref(), asked).await;
    if asked.json {
        print(&show::json(&json!({
            "library": { "id": library.id, "name": library.name },
            "result": if result.is_ok() { "ok" } else { "not_done" },
            "folder": path,
        })))?;
    }
    result?;
    if !asked.json {
        let files = path.map_or_else(String::new, |path| {
            format!(" Its files are in {}.", words::here(&path))
        });
        print(&format!(
            "\"{}\" no longer syncs.{files}\n",
            escape(&library.name)
        ))?;
    }
    Ok(())
}

async fn end(
    daemon: &DaemonClient,
    library: &Place<'_>,
    path: Option<&str>,
    asked: &StopLibrary,
) -> Result<(), Failure> {
    if !asked.json {
        let (here, progress) = if path.is_some() {
            (
                files::here(daemon, &library.id).await?,
                with_folder(daemon.sync_progress(&library.id).await)?,
            )
        } else {
            (None, None)
        };
        let online = here.map_or((0, None), |here| {
            (here.online_files.unwrap_or_default(), here.online_bytes)
        });
        let waiting = progress.map_or(0, |progress| progress.uploading);
        for line in what_stops(path, online, waiting, library.service()) {
            tell(asked.yes, &line)?;
        }
    }
    let question = format!("Stop syncing \"{}\"?", escape(&library.name));
    consent(asked.yes, asked.json, &question, "--yes").await?;
    daemon.stop_library(&library.id).await?;
    Ok(())
}

/// Whether Microsoft gave `account` the permission to look for sites that it was just asked for: a failure says what is
/// in the way.
pub(crate) async fn may_look_for_sites(
    daemon: &DaemonClient,
    account: &Place<'_>,
) -> Result<(), Failure> {
    let answer = daemon.sites_access(&account.id, true).await?;
    match (answer.trouble, answer.access) {
        // It is not known now; the next command finds out.
        (Some(_), _) | (None, None) => Ok(()),
        (None, Some(access)) if access.access == Access::Granted => Ok(()),
        (None, Some(access)) => {
            let trouble = SitesTrouble {
                permission: Some(access),
                ..SitesTrouble::new(SitesReason::Permission)
            };
            Err(refused(trouble_text(&trouble, account, now())))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    fn account(id: &str, name: &str, kind: AccountKind) -> AccountSummary {
        AccountSummary {
            id: id.to_owned(),
            name: name.to_owned(),
            provider: PROVIDER_ONEDRIVE.to_owned(),
            kind,
            email: format!("ada@{id}.example"),
            state: AccountState::UpToDate,
            setup_finished: true,
        }
    }

    fn library(id: &str, account: &str, site: &str) -> LibrarySummary {
        LibrarySummary {
            id: id.to_owned(),
            account: account.to_owned(),
            site: Some(site.to_owned()),
            library: "Documents".to_owned(),
            state: AccountState::UpToDate,
            setup_finished: true,
            read_only: false,
        }
    }

    fn look(first: &str, second: Option<&str>) -> Look {
        Look {
            first: Some(first.to_owned()),
            second: second.map(str::to_owned),
            json: false,
        }
    }

    #[test]
    fn a_library_is_picked_by_its_name_and_an_account_without_one() {
        let accounts = [
            account("a1", "Contoso", AccountKind::Work),
            account("a2", "Fabrikam", AccountKind::Work),
        ];
        let libraries = [
            library("l1", "a1", "Marketing"),
            library("l2", "a2", "marketing"),
            library("l3", "a1", "Plans"),
        ];
        let named = as_accounts(&libraries, &accounts);
        let names: Vec<&str> = named.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Contoso/Marketing - Documents",
                "Fabrikam/marketing - Documents",
                "Plans - Documents"
            ]
        );
        let places = [&accounts[..], &named[..]].concat();
        let id = |wanted: &str| pick(&places, Some(wanted)).map(|one| one.id.clone());
        assert_eq!(id("plans - documents").unwrap(), "l3");
        assert_eq!(id("fabrikam/Marketing - Documents").unwrap(), "l2");
        assert_eq!(id("l1").unwrap(), "l1");
        // The address is the account's, not that of its libraries.
        assert_eq!(id("ada@a1.example").unwrap(), "a1");
        let several = id("Marketing - Documents").unwrap_err();
        assert!(matches!(several, Failure::Usage(_)));
        let several = several.to_string();
        assert!(
            several.contains("id l1") && several.contains("id l2"),
            "{several}"
        );
        assert!(several.contains("ada@a1.example") && several.contains("ada@a2.example"));
        assert!(matches!(id("Documents"), Err(Failure::NotFound(_))));
        // An account that is called so hides neither of them.
        let mut with_one_more = places.clone();
        with_one_more.push(account("a3", "Marketing - Documents", AccountKind::Work));
        let several = pick(&with_one_more, Some("marketing - documents"));
        let several = several.unwrap_err().to_string();
        for one in ["id a3", "id l1", "id l2"] {
            assert!(several.contains(one), "{one}: {several}");
        }
        // Without a name a library is never meant.
        let one = [&accounts[..1], &named[..]].concat();
        assert_eq!(pick(&one, None).unwrap().id, "a1");
    }

    #[test]
    fn a_single_name_is_an_account_if_there_is_one() {
        let accounts = [
            account("a1", "Personal", AccountKind::Personal),
            account("a2", "Contoso", AccountKind::Work),
        ];
        let of = |look: &Look| {
            let (account, looked_for) = meant(&accounts, look)?;
            Ok::<_, Failure>((account.id.clone(), looked_for))
        };
        let second = "a2".to_owned();
        let marketing = Some("marketing".to_owned());
        assert_eq!(of(&look("contoso", None)).unwrap(), (second.clone(), None));
        assert_eq!(
            of(&look("marketing", None)).unwrap(),
            (second.clone(), marketing.clone())
        );
        assert_eq!(
            of(&look("a2", Some("marketing"))).unwrap(),
            (second, marketing)
        );
        let said = of(&look("Personal", None)).unwrap_err().to_string();
        assert!(said.contains("work or school"), "{said}");
        let said = account_for(&accounts[..1], None).unwrap_err().to_string();
        assert!(said.contains("there is none yet"), "{said}");
        assert!(matches!(account_for(&[], None), Err(Failure::NotFound(_))));
    }

    #[test]
    fn what_is_in_the_way_comes_with_what_helps() {
        let account = account("a1", "Con\u{1b}toso", AccountKind::Work);
        let account = Place::new(&account, std::slice::from_ref(&account));
        let address = "https://example.com/\u{202e}";
        let said = |access, own| permission_text(access, own, Some(address), account.service());
        assert!(said(Access::ConsentMissing, false).contains("sign-in --allow sites`"));
        let approval = said(Access::AdminApproval, false);
        assert!(approval.contains("https://example.com/") && !approval.contains('\u{202e}'));
        assert!(said(Access::NotRegistered, true).contains("Sites.Read.All"));
        assert!(!said(Access::NotRegistered, false).contains("client ID"));
        let mut trouble = SitesTrouble::new(SitesReason::Throttled);
        trouble.retry_at = Some(300);
        assert!(trouble_text(&trouble, &account, 0).contains("in 5 minutes"));
        let mut trouble = SitesTrouble::new(SitesReason::NoAnswer);
        trouble.details = Some("HTTP 500\u{1b}".to_owned());
        let text = trouble_text(&trouble, &account, 0);
        assert!(
            text.contains("Details: HTTP 500") && !text.contains('\u{1b}'),
            "{text}"
        );
        let text = trouble_text(&SitesTrouble::new(SitesReason::NotSignedIn), &account, 0);
        assert!(!text.contains('\u{1b}'), "{text}");
    }

    #[test]
    fn a_site_is_taken_only_when_it_is_the_one() {
        let site = |id: &str, name: &str| FoundSite {
            id: id.to_owned(),
            name: name.to_owned(),
            address: None,
        };
        let found = [site("1", "Marketing"), site("2", "Marketing plans")];
        assert_eq!(the_one_called(&found, false, "MARKETING").unwrap().id, "1");
        assert_eq!(the_one_called(&found[1..], false, "plans").unwrap().id, "2");
        let several = the_one_called(&found, false, "mark");
        assert!(matches!(several, Err(Failure::Usage(_))));
        assert!(matches!(
            the_one_called(&[], false, "x"),
            Err(Failure::NotFound(_))
        ));
        // Among those that were not looked at there can be another one.
        let one = the_one_called(&found[1..], true, "plans").unwrap_err();
        assert!(one.to_string().ends_with("and more"), "{one}");
    }

    /// Whatever the service answers, a list comes to its end, and says when it is not all.
    #[tokio::test]
    async fn a_list_that_never_ends_is_cut() {
        let pages = async |next: Option<String>| {
            let page: usize = next.map_or(0, |next| next.parse().unwrap());
            Ok::<_, NoAnswer>((vec![page; 3], Some((page + 1).to_string())))
        };
        let Ok((all, more)) = all_pages(7, pages).await else {
            panic!("no list");
        };
        assert_eq!((all, more), (vec![0, 0, 0, 1, 1, 1, 2], true));
        let nothing =
            async |_: Option<String>| Ok::<_, NoAnswer>((Vec::<u8>::new(), Some("x".to_owned())));
        let Ok((all, more)) = all_pages(7, nothing).await else {
            panic!("no list");
        };
        assert_eq!((all.len(), more), (0, true));
        // Exactly as many as fit are all.
        let last = async |_: Option<String>| Ok::<_, NoAnswer>((vec![1; 7], None));
        let Ok((all, more)) = all_pages(7, last).await else {
            panic!("no list");
        };
        assert_eq!((all.len(), more), (7, false));
    }

    #[test]
    fn a_library_of_a_site_is_taken_only_when_it_is_the_only_one() {
        let library = |n: usize| FoundLibrary {
            drive: format!("b!{n}"),
            name: format!("Library {n}"),
            address: None,
            added: None,
            also_with: None,
        };
        assert_eq!(the_only(vec![library(1)], false, "x").unwrap().drive, "b!1");
        assert!(the_only(vec![library(1)], true, "x").is_err());
        assert!(matches!(
            the_only(Vec::new(), false, "x"),
            Err(Failure::NotSetUp(_))
        ));
        let many = the_only((0..NAMED_MAX + 1).map(library).collect(), false, "x");
        let many = many.unwrap_err().to_string();
        assert!(
            many.ends_with("and more") && !many.contains("Library 20"),
            "{many}"
        );
    }

    #[test]
    fn ending_a_library_says_what_leaves() {
        let said = what_stops(
            Some("/home/ada/Contoso"),
            (3, Some(4096)),
            1,
            Service::of_library(&"1".repeat(32)),
        )
        .join("\n");
        for part in [
            "nothing changes on the site",
            "3 files (4 KB) are online only. They leave this computer",
            "1 change hasn't been uploaded yet. It stays",
            "`asya-drive-cli files 11111111111111111111111111111111 --everything`",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert_eq!(
            what_stops(None, (0, None), 0, Service::SHAREPOINT),
            ["Asya Drive forgets this library."]
        );
    }
}

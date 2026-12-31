use std::collections::HashSet;

use proptest::prelude::*;

use super::*;

const TENANT: &str = "11111111-2222-3333-4444-555555555555";
const CLIENT: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

/// Without the isolates around names, which nobody sees.
fn plain(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

fn text<'a>(record: &'a Record, name: &str) -> &'a str {
    match record.iter().find(|(key, _)| *key == name) {
        Some((_, Value::Text(text))) => text,
        other => panic!("{name}: {other:?}"),
    }
}

const ALL: [Missing; 6] = [
    Missing::Consent,
    Missing::Administrator,
    Missing::Refused,
    Missing::NotInOwnClient,
    Missing::NotInBuiltIn,
    Missing::Unknown,
];

#[test]
fn every_missing_permission_says_who_can_do_something() {
    for (missing, sites, uploads_are) in [
        (
            Missing::Consent,
            ["", "Allow in browser"],
            ["", "Allow in browser"],
        ),
        (
            Missing::Administrator,
            ["Check again", "Copy a request for your administrator"],
            ["Try again", "Copy a request for your administrator"],
        ),
        (
            Missing::Refused,
            ["Copy details", "Check again"],
            ["Copy details", "Try again"],
        ),
        (
            Missing::NotInOwnClient,
            ["", "Check again"],
            ["", "Try again"],
        ),
        (
            Missing::NotInBuiltIn,
            ["", "Check again"],
            ["", "Try again"],
        ),
        (
            Missing::Unknown,
            ["", "Check again"],
            ["Copy details", "Try again"],
        ),
    ] {
        let card = permission(missing, "what Microsoft said");
        assert_eq!([card.other.text, card.primary.text], sites, "{missing:?}");
        // The way by an address needs no permission, so it is always named.
        assert!(
            card.text.to_lowercase().contains("paste the"),
            "{missing:?}"
        );
        let group = uploads(missing, false);
        assert_eq!(
            [group.other.text, group.primary.text],
            uploads_are,
            "{missing:?}"
        );
        assert!(group.text.ends_with("are only on this computer."));
    }
    // Only a user who can agree is sent to the browser, and only an administrator's matter to one.
    assert!(
        uploads(Missing::Consent, false)
            .text
            .contains("your permission")
    );
    assert!(
        !uploads(Missing::Consent, false)
            .text
            .contains("administrator")
    );
    assert!(
        !uploads(Missing::Unknown, false)
            .text
            .contains("administrator")
    );
}

#[test]
fn details_show_where_no_word_of_ours_says_what_it_is() {
    for missing in ALL {
        let unknown = matches!(missing, Missing::NotInBuiltIn | Missing::Unknown);
        assert_eq!(permission(missing, "x").details.is_empty(), !unknown);
        let copies = uploads(missing, false).other.does == Some(Action::CopyUploadsDetails);
        assert_eq!(
            copies,
            matches!(missing, Missing::Refused | Missing::Unknown)
        );
    }
}

#[test]
fn in_a_library_nobody_agrees_to_what_may_not_help() {
    for missing in ALL {
        let group = uploads(missing, true);
        assert_eq!(group.primary.does, Some(Action::OpenSite));
        assert_eq!(group.other.does, Some(Action::RetryUploads));
        assert!(!group.text.contains("permission") && !group.text.contains("OneDrive"));
    }
}

#[test]
fn the_request_has_the_address_only_when_it_is_ours() {
    let sites = format!(
        "https://login.microsoftonline.com/{TENANT}/v2.0/adminconsent?client_id={CLIENT}\
         &scope=https%3A%2F%2Fgraph.microsoft.com%2FSites.Read.All&redirect_uri=http%3A%2F%2Flocalhost"
    );
    let uploads = format!(
        "https://login.microsoftonline.com/{TENANT}/v2.0/adminconsent?client_id={CLIENT}\
         &scope=00000003-0000-0ff1-ce00-000000000000%2FMyFiles.Write&redirect_uri=http%3A%2F%2Flocalhost"
    );
    assert_eq!(
        request(Wants::Sites, None, Some(&sites)),
        format!(
            "Please approve one more permission for the app Asya Drive (client ID {CLIENT}) for our organisation: \
             Sites.Read.All, delegated. With it Asya Drive shows a user the SharePoint sites that user can open \
             anyway, and finds them by name. It can't change anything with it. Approve it here: {sites}"
        )
    );
    let asked = request(Wants::Uploads, Some(TENANT), Some(&uploads));
    // The client of the link, not another one.
    assert!(asked.contains(CLIENT) && asked.ends_with(&uploads));
    for (wants, wrong) in [
        // That of the other permission: the administrator would approve something else than the text says.
        (Wants::Sites, uploads.clone()),
        (Wants::Uploads, sites.clone()),
        (Wants::Sites, format!("{sites}&prompt=none")),
        (
            Wants::Sites,
            sites.replace("https://login.", "https://login.evil."),
        ),
        (Wants::Sites, sites.replace("localhost", "evil.example")),
        (Wants::Sites, sites.replace(CLIENT, "x")),
        (Wants::Sites, String::new()),
    ] {
        let asked = request(wants, Some(CLIENT), Some(&wrong));
        assert!(
            asked.contains(CLIENT) && !asked.contains("https://login"),
            "{asked}"
        );
        assert!(asked.ends_with("under Enterprise applications."));
    }
    assert!(!request(Wants::Sites, Some("no id"), None).contains("client ID"));
}

#[test]
fn an_address_is_told_from_words() {
    for address in [
        "https://contoso.sharepoint.com/sites/x",
        "contoso.SharePoint.com/sites/x",
        "http://example.com",
    ] {
        assert!(is_address(address), "{address}");
    }
    for words in ["", "Marketing", "SharePoint training", "v1.2: plans", "a/b"] {
        assert!(!is_address(words), "{words}");
    }
}

#[test]
fn what_an_address_leads_to_is_said() {
    let said = |at| plain(&address_line(at, "ada@contoso.example"));
    assert_eq!(said(AtAddress::Looking), "Looking at this address…");
    assert!(said(AtAddress::NoAccess).starts_with("ada@contoso.example can't open this."));
    assert!(said(AtAddress::Nothing).contains("nothing there that ada@contoso.example can see"));
    assert!(said(AtAddress::SomethingElse).contains("somebody else's OneDrive"));
    assert!(said(AtAddress::NotSharePoint).contains("sharepoint.com"));
    assert!(said(AtAddress::SiteWithoutPermission).contains("let Asya Drive look for sites"));
}

#[test]
fn a_library_that_is_only_read_says_why() {
    let every = shared(Some("https://contoso.sharepoint.com/sites/x"), None);
    assert_eq!(every.title, "For everyone on this site");
    assert_eq!(
        (every.open.does, every.why.does),
        (Some(Action::OpenSite), None)
    );
    let read = shared(None, Some(ReadOnly::CheckOut));
    assert_eq!(read.title, "Files are only read here");
    // Without an address there is nothing to open.
    assert_eq!(
        (read.open.does, read.why.does),
        (None, Some(Action::WhyReadOnly))
    );
    let mut reasons = HashSet::new();
    for why in [
        ReadOnly::CheckOut,
        ReadOnly::RequiredColumns,
        ReadOnly::Approval,
        ReadOnly::Protected,
        ReadOnly::Other,
    ] {
        let said = why_read_only(why);
        assert!(said.ends_with("upload it on the site."), "{said}");
        assert!(reasons.insert(said));
    }
}

fn library(id: &str, state: &str, mark: Mark, tone: Tone) -> LibraryRow {
    row(
        id,
        ("Marketing", "Documents"),
        "Contoso",
        state,
        (mark, tone),
    )
}

#[test]
fn a_state_that_stays_stands_before_the_librarys_name() {
    let done = library("a", "Up to date", Mark::Done, Tone::Success);
    assert_eq!(
        (done.site.as_str(), done.line.as_str()),
        ("Marketing", "Documents")
    );
    let syncing = library("a", "Syncing 3 files", Mark::Working, Tone::Accent);
    assert_eq!(syncing.line, "Documents");
    let paused = library("a", "Paused", Mark::Paused, Tone::Muted);
    assert_eq!(paused.line, "Paused · Documents");
    assert_eq!(plain(&paused.tip), "Marketing - Documents\nPaused");
    assert_eq!(
        plain(&paused.spoken),
        "Marketing, Documents, SharePoint library of Contoso, Paused"
    );
    let unknown = library("a", "", Mark::Waits, Tone::Muted);
    assert_eq!(unknown.line, "Documents");
}

fn below(count: usize, troubled: usize, hidden: bool) -> AccountLibraries {
    AccountLibraries {
        account: "one".to_owned(),
        name: "Contoso".to_owned(),
        rows: (0..count)
            .map(|index| {
                if index < troubled {
                    library(
                        &index.to_string(),
                        "Needs attention",
                        Mark::Attention,
                        Tone::Warning,
                    )
                } else {
                    library(&index.to_string(), "Up to date", Mark::Done, Tone::Success)
                }
            })
            .collect(),
        hidden,
        troubled: false,
    }
}

#[test]
fn from_four_libraries_on_they_can_be_hidden() {
    let few = below(3, 1, true).record(0);
    assert!(few.contains(&("folds", false.into())) && few.contains(&("folded", false.into())));
    assert_eq!(
        (text(&few, "state"), text(&few, "spoken")),
        ("", "3 libraries")
    );
    let many = below(4, 1, true).record(2);
    assert!(many.contains(&("folded", true.into())) && many.contains(&("first", 2.0_f64.into())));
    assert_eq!(text(&many, "state"), "1 library needs attention");
    assert_eq!(
        (text(&many, "mark"), text(&many, "dot")),
        ("attention", "warning")
    );
    assert_eq!(text(&many, "spoken"), "4 libraries, hidden");
    assert_eq!(
        plain(text(&many, "foldText")),
        "Show the libraries of Contoso"
    );
    // Shown, each speaks for itself; and what the account needs itself comes first.
    assert_eq!(text(&below(4, 1, false).record(0), "state"), "");
    let account = AccountLibraries {
        troubled: true,
        ..below(5, 2, true)
    };
    assert_eq!(text(&account.record(0), "state"), "");
    assert_eq!(
        text(&below(5, 2, true).record(0), "state"),
        "2 libraries need attention"
    );
    // None yet: that is where the first one will appear.
    let none = below(0, 0, false).record(0);
    assert_eq!(
        (text(&none, "add"), text(&none, "spoken")),
        ("Add a library", "")
    );
}

#[test]
fn libraries_are_numbered_across_the_accounts() {
    let view = LibrariesView {
        of: vec![below(2, 0, false), below(1, 0, false)],
        ..LibrariesView::default()
    };
    let record = view.record();
    let Some((_, Value::List(of))) = record.iter().find(|(name, _)| *name == "of") else {
        panic!("{record:?}");
    };
    assert!(
        of[0].contains(&("first", 0.0_f64.into())) && of[1].contains(&("first", 2.0_f64.into()))
    );
}

#[test]
fn a_sites_second_line_says_what_it_has() {
    let of = |has: &SiteHas| {
        site(
            "s",
            "Marketing",
            Some("contoso.sharepoint.com/sites/m"),
            false,
            has,
        )
    };
    let unread = of(&SiteHas::Unread { pressed: true });
    assert_eq!(
        (unread.text.as_str(), unread.button),
        ("Looking for its libraries…", "Add")
    );
    assert!(unread.busy);
    let one = |here| SiteHas::One {
        library: "Documents".to_owned(),
        here,
    };
    let free = of(&one(Here::No));
    assert_eq!((free.text.as_str(), free.button), ("Documents", "Add"));
    assert_eq!(plain(&free.button_spoken), "Add Marketing");
    assert_eq!(
        free.description,
        "Documents, contoso.sharepoint.com/sites/m"
    );
    let added = of(&one(Here::Added(
        "~/Contoso/Marketing - Documents".to_owned(),
    )));
    assert!(added.added && added.button.is_empty() && added.button_spoken.is_empty());
    assert!(plain(&added.description).ends_with("Added, in ~/Contoso/Marketing - Documents"));
    assert!(plain(&added.tip).ends_with("\nIn ~/Contoso/Marketing - Documents"));
    assert_eq!(of(&one(Here::Unfinished)).button, "Continue setup");
    let elsewhere = of(&one(Here::Elsewhere("Fabrikam".to_owned())));
    assert_eq!(
        plain(&elsewhere.text),
        "Documents · also synced with Fabrikam"
    );
    assert_eq!(elsewhere.button, "Add");
    let several = of(&SiteHas::Several {
        count: 3,
        opened: false,
    });
    assert_eq!(
        (several.text.as_str(), several.button),
        ("3 libraries", "Choose…")
    );
    assert!(several.opens && !several.opened);
    assert_eq!(
        plain(&several.button_spoken),
        "Choose a library of Marketing"
    );
    assert_eq!(of(&SiteHas::None).button, "");
    assert_eq!(of(&SiteHas::Failed).button, "Try again");
    // Two sites of one name are told apart by their addresses.
    let twice = site(
        "s",
        "Marketing",
        Some("contoso.sharepoint.com/sites/m"),
        true,
        &one(Here::No),
    );
    assert_eq!(twice.text, "Documents · contoso.sharepoint.com/sites/m");
}

#[test]
fn a_library_below_its_site_has_its_own_button() {
    let free = library_of("l", "Plans", &Here::No);
    assert!(free.child && free.text.is_empty());
    assert_eq!((free.title.as_str(), free.button), ("Plans", "Add"));
    let elsewhere = library_of("l", "Plans", &Here::Elsewhere("Fabrikam".to_owned()));
    assert_eq!(plain(&elsewhere.text), "Also synced with Fabrikam");
    assert_eq!(elsewhere.description, elsewhere.text);
    let added = library_of("l", "Plans", &Here::Added("~/x".to_owned()));
    assert!(added.added && added.button.is_empty());
    assert_eq!(plain(&added.description), "Added, in ~/x");
}

#[test]
fn the_list_never_says_that_there_are_no_sites() {
    let email = "ada@contoso.example";
    let none = listing(&Listing::NoneFollowed, email);
    assert_eq!(
        none.text,
        "No followed sites here. Search for one, or paste its address."
    );
    let nothing = listing(&Listing::NoMatch("plans".to_owned()), email);
    assert_eq!(plain(&nothing.title), "No site matches \"plans\"");
    assert!(plain(&nothing.text).contains("ada@contoso.example can open"));
    assert!(listing(&Listing::Loading, email).spinner);
    assert!(
        listing(&Listing::Wait(1), email)
            .text
            .ends_with("in 1 second.")
    );
    assert!(
        listing(&Listing::Wait(20), email)
            .text
            .ends_with("in 20 seconds.")
    );
    let failed = listing(&Listing::NoAnswer("503".to_owned()), email);
    assert_eq!(
        (failed.button, failed.details.as_str()),
        (Again::TryAgain, "503")
    );
    let out = listing(&Listing::SignedOut("Contoso".to_owned()), email);
    assert_eq!(out.button, Again::ShowAccount);
}

#[test]
fn stopping_says_what_leaves_and_what_never_arrives() {
    let name = name_of("Marketing", "Documents");
    let plain_stop = stop_syncing(
        &name,
        Some("~/Contoso/Marketing - Documents"),
        OnlineOnly::None,
        0,
    );
    assert_eq!(
        plain(&plain_stop.title),
        "Stop syncing Marketing - Documents?"
    );
    assert!(plain_stop.body.ends_with("nothing changes on the site."));
    assert_eq!(plain_stop.warning, "");
    let both = stop_syncing(
        &name,
        Some("~/x"),
        OnlineOnly::Files(1200, Some(3 << 30)),
        1,
    );
    assert!(
        both.body
            .contains("1,200 files (3 GB) are online only. They leave")
    );
    assert_eq!(
        both.warning,
        "1 change hasn't been uploaded yet. It stays in the folder but won't reach the site."
    );
    let one = stop_syncing(&name, Some("~/x"), OnlineOnly::Files(1, Some(2 << 20)), 5);
    assert!(one.body.contains("1 file (2 MB) is online only. It leaves"));
    assert!(one.warning.starts_with("5 changes haven't"));
}

/// What nobody knows is never "nothing leaves".
#[test]
fn files_that_leave_are_told_of_also_when_nobody_can_count_them() {
    let said = |online| stop_syncing("x", Some("~/x"), online, 0).body;
    assert!(said(OnlineOnly::Unknown).contains("Files that are online only leave this computer"));
    assert!(!said(OnlineOnly::None).contains("online only"));
    assert!(!said(OnlineOnly::Files(0, None)).contains("online only"));
    assert!(said(OnlineOnly::Files(3, None)).contains("3 files are online only"));
    // Without a folder there are none.
    assert!(
        !stop_syncing("x", None, OnlineOnly::Unknown, 0)
            .body
            .contains("online only")
    );

    let some = OnlineOnly::Files(2, Some(10));
    assert_eq!(some.and(OnlineOnly::None), some);
    assert_eq!(some.and(some), OnlineOnly::Files(4, Some(20)));
    assert_eq!(
        some.and(OnlineOnly::Files(1, None)),
        OnlineOnly::Files(3, None)
    );
    assert_eq!(some.and(OnlineOnly::Unknown), OnlineOnly::Unknown);
    assert_eq!(sign_out(0, OnlineOnly::Unknown), "");
    assert!(sign_out(2, OnlineOnly::Unknown).ends_with("stay in the library."));
}

#[test]
fn a_deletion_for_others_says_so() {
    let many = delete_for_everyone(2100, "Marketing");
    assert_eq!(many.title, "Delete 2,100 files for everyone?");
    assert_eq!(
        plain(&many.body),
        "Everyone who uses Marketing loses them. For up to 93 days they can be brought back from the site's \
         recycle bin."
    );
    let one = delete_for_everyone(1, "Marketing");
    assert_eq!(one.title, "Delete 1 file for everyone?");
    assert!(one.body.contains("loses it. For up to 93 days it can"));
}

proptest! {
    /// Names of sites and libraries are whatever somebody typed there.
    #[test]
    fn no_name_turns_the_words_around_it(name in any::<String>()) {
        for text in [
            name_of(&name, &name),
            site("s", &name, Some(&name), true, &SiteHas::One { library: name.clone(), here: Here::No }).text,
            library_of("l", &name, &Here::Elsewhere(name.clone())).text,
            row("a", (&name, &name), &name, "Paused", (Mark::Paused, Tone::Muted)).spoken,
            listing(&Listing::NoMatch(name.clone()), &name).title,
            delete_for_everyone(2, &name).body,
        ] {
            // Only our own isolates are left of what turns text around, and each is closed.
            let opened = text.matches('\u{2068}').count();
            prop_assert_eq!(opened, text.matches('\u{2069}').count());
            let turns = text.chars().any(|c| ('\u{202A}'..='\u{202E}').contains(&c) || c == '\n');
            prop_assert!(!turns);
        }
    }
}

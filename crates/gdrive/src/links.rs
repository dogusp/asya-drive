//! Link files: what stands on the disk for a Google document, which has no content to download
//! (ARCHITECTURE §5). Pure functions; writing the file is the engine's.
//!
//! A link file is a small HTML page: it opens in the browser from every file manager, also where
//! Asya Drive is not installed. The page goes to the document at once
//! (<https://html.spec.whatwg.org/multipage/semantics.html#attr-meta-http-equiv-refresh>) and holds
//! an ordinary link for a browser that does not. It has no script, and its policy lets it load
//! nothing. The address is built here from the document's checked id, and never copied from what
//! Google says of the document.
//!
//! The page is always the same for the same document, and [`read_link_file`] takes only exactly
//! such a page for one of ours. **Changing one byte of it makes every link file already on a disk
//! look edited**: a new form needs the old one to be read as well.

use crate::ids::ItemId;
use crate::names::Name;

/// What a link file's name ends with.
pub const LINK_SUFFIX: &str = ".html";

/// No link file is larger, in bytes: a name Linux can hold is at most 255 bytes long.
pub const MAX_LINK_FILE: usize = 8 * 1024;

/// The line that says whose page it is.
const MARK: &str = r#"<meta name="generator" content="Asya Drive link file">"#;

/// The kinds of items that are only opened in a browser
/// (<https://developers.google.com/workspace/drive/api/guides/mime-types>).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NativeKind {
    /// Google Docs.
    Document,
    /// Google Sheets.
    Spreadsheet,
    /// Google Slides.
    Presentation,
    /// Google Drawings.
    Drawing,
    /// Google Forms.
    Form,
    /// Something another service stored a reference to (a third-party shortcut).
    ThirdParty,
    /// A file encrypted on the client: what Google would give are bytes nobody can read here, and
    /// writing plain ones over them would break it.
    Encrypted,
    /// Any other type of Google's own: sites, maps, scripts, and those that are still to come.
    Other,
}

impl NativeKind {
    /// The kind a MIME type names; `None` for a file's, a folder's and a shortcut's.
    pub(crate) fn of(mime: &str) -> Option<Self> {
        // Encrypted files carry the type of what is in them behind a semicolon.
        let mime = mime.split(';').next().unwrap_or(mime).trim_end();
        if mime == "application/vnd.google-gsuite.encrypted" {
            return Some(Self::Encrypted);
        }
        if mime.starts_with("application/vnd.google-gemini.") {
            return Some(Self::Other);
        }
        Some(match mime.strip_prefix("application/vnd.google-apps.")? {
            "folder" | "shortcut" => return None,
            "document" => Self::Document,
            "spreadsheet" => Self::Spreadsheet,
            "presentation" => Self::Presentation,
            "drawing" => Self::Drawing,
            "form" => Self::Form,
            "drive-sdk" => Self::ThirdParty,
            _ => Self::Other,
        })
    }
}

/// Where the document `id` opens in a browser. The addresses of the three editors are the ones
/// Google's API guides give; everything else goes through Drive, which knows what opens it.
#[must_use]
pub fn web_address(kind: NativeKind, id: &ItemId) -> String {
    let editor = match kind {
        NativeKind::Document => "document",
        NativeKind::Spreadsheet => "spreadsheets",
        NativeKind::Presentation => "presentation",
        _ => return format!("https://drive.google.com/open?id={id}"),
    };
    format!("https://docs.google.com/{editor}/d/{id}/edit")
}

/// The name of the link file for a document called `name`. It may be one Linux cannot hold
/// ([`name_issue`](crate::name_issue)). A document "a.html" gets "a.html.html", so that it does not
/// meet a file "a.html".
#[must_use]
pub fn link_file_name(name: &str) -> String {
    format!("{name}{LINK_SUFFIX}")
}

/// The name of the document whose link file is called `local`; `None` when no link file is, and
/// when the document's name would be one Linux cannot hold ("..html"): renamed so, the document
/// would lose its link file.
#[must_use]
pub fn document_name(local: &str) -> Option<&str> {
    local
        .strip_suffix(LINK_SUFFIX)
        .filter(|name| crate::name_issue(name).is_none())
}

/// The whole content of the link file for the document `id` called `name`. The same document
/// gives the same bytes every time, so that a file nobody changed can be told by comparing.
#[must_use]
pub fn link_file_content(kind: NativeKind, id: &ItemId, name: &str) -> String {
    let address = web_address(kind, id);
    let name = escaped(name);
    // `default-src 'none'` forbids loading anything, scripts too. Going to another page is no
    // loading, so the policy lets the refresh be.
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; form-action 'none'">
<meta name="referrer" content="no-referrer">
{MARK}
<meta name="color-scheme" content="light dark">
<meta http-equiv="refresh" content="0; url={address}">
<title>{name}</title>
</head>
<body>
<p>This document is in Google Drive. If it does not open by itself, open it here:</p>
<p><a href="{address}" rel="noreferrer"><bdi>{name}</bdi></a></p>
</body>
</html>
"#
    )
}

/// `text` as text in a page: nothing in it can start or end an element, and what HTML does not
/// allow in a page (control characters, noncharacters) becomes U+FFFD. Line ends and tabs, which a
/// page shows as a space, become one.
fn escaped(text: &str) -> String {
    let mut value = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => value.push_str("&amp;"),
            '<' => value.push_str("&lt;"),
            '>' => value.push_str("&gt;"),
            '\n' | '\r' | '\t' => value.push(' '),
            other if other.is_control() || is_noncharacter(other) => value.push('\u{fffd}'),
            other => value.push(other),
        }
    }
    value
}

fn is_noncharacter(character: char) -> bool {
    matches!(character, '\u{fdd0}'..='\u{fdef}') || u32::from(character) & 0xfffe == 0xfffe
}

/// What [`escaped`] made, as text again.
fn unescaped(text: &str) -> String {
    // `&` last: "&amp;lt;" is the text "&lt;".
    (text.replace("&lt;", "<").replace("&gt;", ">")).replace("&amp;", "&")
}

/// Whether a file on the disk is a link file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkCheck {
    /// Byte for byte one that this crate makes. It is never uploaded as a file. Whether it is *the*
    /// link file of its document, or a copy of it, is the state database's to say.
    Ours(LinkTarget),
    /// It was one, and somebody changed it: a file of the user's, treated as every other one.
    /// Never written over and never removed as a link file.
    Edited,
    /// Any other file, a page made by hand too.
    Other,
}

/// Where a link file leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTarget {
    /// The document.
    pub id: ItemId,
    /// Its name when the file was made, as the page shows it: characters a page cannot hold are
    /// lost. To be shown; what tells whether a link file is up to date is its whole content.
    pub name: Name,
}

/// Reads a file from the disk: whether it is a link file of ours. `content` is the whole file, or
/// more than [`MAX_LINK_FILE`] bytes from its start: a larger one is none, so no more need be read.
#[must_use]
pub fn read_link_file(content: &[u8]) -> LinkCheck {
    if content.len() <= MAX_LINK_FILE
        && let Ok(page) = std::str::from_utf8(content)
        && let Some(target) = target(page)
    {
        return LinkCheck::Ours(target);
    }
    let start = &content[..content.len().min(MAX_LINK_FILE)];
    let is_marked = (start.windows(MARK.len())).any(|part| part == MARK.as_bytes());
    if is_marked {
        LinkCheck::Edited
    } else {
        LinkCheck::Other
    }
}

/// Where `page` leads, when making it again from that gives the same page.
fn target(page: &str) -> Option<LinkTarget> {
    let (_, rest) = page.split_once("content=\"0; url=")?;
    let (address, rest) = rest.split_once('"')?;
    let (_, rest) = rest.split_once("<title>")?;
    let (name, _) = rest.split_once("</title>")?;
    let name = unescaped(name);
    // One for each form of address there is.
    [
        NativeKind::Document,
        NativeKind::Spreadsheet,
        NativeKind::Presentation,
        NativeKind::Other,
    ]
    .into_iter()
    .find_map(|kind| {
        let id = document_id(kind, address)?;
        (link_file_content(kind, &id, &name) == page).then(|| LinkTarget {
            id,
            name: Name::new(&name),
        })
    })
}

/// The id in an address [`web_address`] made for `kind`.
fn document_id(kind: NativeKind, address: &str) -> Option<ItemId> {
    let id = match kind {
        NativeKind::Document | NativeKind::Spreadsheet | NativeKind::Presentation => {
            address.strip_suffix("/edit")?.rsplit('/').next()?
        }
        _ => address.rsplit('=').next()?,
    };
    let id = ItemId::new(id).ok()?;
    (web_address(kind, &id) == address).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::MAX_LOCAL_NAME;
    use proptest::prelude::*;

    fn id() -> ItemId {
        ItemId::new("1AbC-_x").unwrap()
    }

    /// The form on the disks of everybody who has a link file. When this fails, the old form has to
    /// be read as well.
    const PAGE: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; base-uri 'none'; form-action 'none'">
<meta name="referrer" content="no-referrer">
<meta name="generator" content="Asya Drive link file">
<meta name="color-scheme" content="light dark">
<meta http-equiv="refresh" content="0; url=https://docs.google.com/document/d/1AbC-_x/edit">
<title>Plan &amp; "costs"</title>
</head>
<body>
<p>This document is in Google Drive. If it does not open by itself, open it here:</p>
<p><a href="https://docs.google.com/document/d/1AbC-_x/edit" rel="noreferrer"><bdi>Plan &amp; "costs"</bdi></a></p>
</body>
</html>
"#;

    fn ours(content: &str) -> LinkTarget {
        match read_link_file(content.as_bytes()) {
            LinkCheck::Ours(target) => target,
            other => panic!("{other:?}: {content}"),
        }
    }

    #[test]
    fn a_link_file_is_this_page() {
        let name = "Plan & \"costs\"";
        assert_eq!(link_file_content(NativeKind::Document, &id(), name), PAGE);
        let target = ours(PAGE);
        assert_eq!((target.id, target.name.as_str()), (id(), name));
    }

    /// It is the page of a document of that name, whoever wrote it: only the new name typed there
    /// could be lost, and the id is what counts.
    #[test]
    fn a_page_with_another_name_in_both_places_is_still_ours() {
        let target = ours(&PAGE.replace("Plan", "Draft"));
        assert_eq!(
            (target.id, target.name.as_str()),
            (id(), "Draft & \"costs\"")
        );
    }

    #[test]
    fn a_link_files_name_is_the_documents_with_the_ending() {
        assert_eq!(link_file_name("Plan"), "Plan.html");
        assert_eq!(link_file_name("a.html"), "a.html.html");
        for (local, document) in [
            ("Plan.html", Some("Plan")),
            ("a.html.html", Some("a.html")),
            (".html", None),
            ("..html", None),
            ("...html", None),
            ("....html", Some("...")),
            ("Plan.HTML", None),
            ("Plan.htm", None),
            ("Plan", None),
        ] {
            assert_eq!(document_name(local), document, "{local}");
        }
    }

    #[test]
    fn a_page_somebody_changed_is_not_ours() {
        let marked = [
            PAGE.replace("Plan", "Plan 2").replacen("Plan 2", "Plan", 1),
            PAGE.replace("</body>", "<p>My notes</p>\n</body>"),
            PAGE.replace("docs.google.com", "docs.example.com"),
            PAGE.replace("https:", "http:"),
            PAGE.replace("1AbC-_x", "../x"),
            PAGE.replace('\n', "\r\n"),
            PAGE.trim_end().to_owned(),
            format!("{PAGE}\n"),
            format!("\u{feff}{PAGE}"),
            format!("{PAGE}{}", " ".repeat(MAX_LINK_FILE)),
            MARK.to_owned(),
        ];
        for page in marked {
            assert_eq!(read_link_file(page.as_bytes()), LinkCheck::Edited, "{page}");
        }
        let by_hand = r#"<meta http-equiv="refresh" content="0; url=https://docs.google.com/document/d/1AbC-_x/edit"><title>Plan</title>"#;
        for page in ["", "Plan", by_hand, &PAGE.replace(MARK, "")] {
            assert_eq!(read_link_file(page.as_bytes()), LinkCheck::Other, "{page}");
        }
        // Not text, and marked all the same.
        let mut bytes = PAGE.as_bytes().to_vec();
        bytes.push(0xff);
        assert_eq!(read_link_file(&bytes), LinkCheck::Edited);
    }

    #[test]
    fn the_longest_link_file_can_be_read_back() {
        let id = ItemId::new(&"x".repeat(crate::MAX_ID_LEN)).unwrap();
        for character in ["&", "\u{1}", "a"] {
            let name = character.repeat(MAX_LOCAL_NAME - LINK_SUFFIX.len());
            let content = link_file_content(NativeKind::Spreadsheet, &id, &name);
            assert!(content.len() <= MAX_LINK_FILE, "{}", content.len());
            assert_eq!(ours(&content).id, id);
        }
    }

    #[test]
    fn each_kind_opens_where_it_can() {
        for (kind, address) in [
            (
                NativeKind::Spreadsheet,
                "https://docs.google.com/spreadsheets/d/1AbC-_x/edit",
            ),
            (
                NativeKind::Presentation,
                "https://docs.google.com/presentation/d/1AbC-_x/edit",
            ),
            (NativeKind::Form, "https://drive.google.com/open?id=1AbC-_x"),
            (
                NativeKind::ThirdParty,
                "https://drive.google.com/open?id=1AbC-_x",
            ),
        ] {
            assert_eq!(web_address(kind, &id()), address);
        }
    }

    #[test]
    fn types_are_told_from_files() {
        for (mime, kind) in [
            (
                "application/vnd.google-apps.document",
                Some(NativeKind::Document),
            ),
            (
                "application/vnd.google-apps.drive-sdk",
                Some(NativeKind::ThirdParty),
            ),
            (
                "application/vnd.google-apps.drive-sdk.12345",
                Some(NativeKind::Other),
            ),
            (
                "application/vnd.google-apps.something-new",
                Some(NativeKind::Other),
            ),
            ("application/vnd.google-gemini.gem", Some(NativeKind::Other)),
            (
                "application/vnd.google-gsuite.encrypted; content=\"text/plain\"",
                Some(NativeKind::Encrypted),
            ),
            ("application/vnd.google-apps.folder", None),
            ("application/vnd.google-apps.shortcut", None),
            ("text/plain", None),
            ("application/octet-stream", None),
        ] {
            assert_eq!(NativeKind::of(mime), kind, "{mime}");
        }
    }

    #[test]
    fn a_name_stays_text() {
        let name = "</title><script>alert(1)</script>&lt;\n\0\u{85}\u{ffff}\u{202e}x";
        let content = link_file_content(NativeKind::Document, &id(), name);
        let shown = "&lt;/title&gt;&lt;script&gt;alert(1)&lt;/script&gt;&amp;lt; \u{fffd}\u{fffd}\u{fffd}\u{202e}x";
        assert!(content.contains(&format!("<title>{shown}</title>")));
        assert!(content.contains(&format!("<bdi>{shown}</bdi>")));
        assert_eq!(
            ours(&content).name.as_str(),
            "</title><script>alert(1)</script>&lt; \u{fffd}\u{fffd}\u{fffd}\u{202e}x"
        );
    }

    proptest! {
        #[test]
        fn whatever_the_name_the_page_is_the_same_but_for_it(
            name in prop_oneof![any::<String>(), "[&<>;ampltg\"' \n]{0,40}"],
        ) {
            let kinds = [NativeKind::Document, NativeKind::Spreadsheet, NativeKind::Presentation,
                NativeKind::Drawing, NativeKind::Other];
            for kind in kinds {
                let content = link_file_content(kind, &id(), &name);
                let empty = link_file_content(kind, &id(), "");
                // No name adds an element, a line or an attribute.
                for mark in ['<', '>', '\n'] {
                    prop_assert_eq!(content.matches(mark).count(), empty.matches(mark).count());
                }
                prop_assert!(!content.chars().any(|c| c.is_control() && c != '\n'));
                if content.len() <= MAX_LINK_FILE {
                    prop_assert_eq!(ours(&content).id, id());
                }
            }
        }
    }
}

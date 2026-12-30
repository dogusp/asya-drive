//! What never leaves with a report, also when its user lets names in (DESIGN §9.5): ids, addresses, the
//! names of the computer and of its user in paths, and anything shaped like a token.
//!
//! This is the second of two nets. The first is that a report is built from facts chosen one by one
//! ([`super::facts`], [`super::log`]), where text from outside is only let in with the names; this one goes
//! over each such text. It rather takes out too much: a report is read by people, who can ask.

use std::{net::IpAddr, path::Path};

use asya_drive_ipc::types::is_forbidden_in_name;

const ADDRESS: &str = "[address]";
const COMPUTER: &str = "[computer]";
const DOMAIN: &str = "[domain]";
const ID: &str = "[id]";
const REMOVED: &str = "[removed]";
const USER: &str = "[user]";

/// A word with one of these holds a secret, or is the name of the one that follows.
const SECRET_NAMES: &[&str] = &[
    "access_token",
    "refresh_token",
    "id_token",
    "client_secret",
    "code_verifier",
    "authorization",
    "bearer",
    "password:",
];

/// A word with one of these holds a secret itself: parts of addresses and forms, and how the tokens of
/// Microsoft and Google begin. In lower case.
const SECRET_PARTS: &[&str] = &[
    "code=",
    "code%3d",
    "state=",
    "state%3d",
    "sig=",
    "token=",
    "password=",
    "tempauth",
    "_bay.",
    "ya29.",
    "gocspx-",
    "1//0",
];

/// The ends of host names that say whose they are. A name such as `report.pdf` has the same shape as one,
/// so others are only known by a port or by the `://` before them.
const HOST_ENDS: &[&str] = &[
    ".sharepoint.com",
    ".onmicrosoft.com",
    ".svc.ms",
    ".1drv.com",
    ".googleusercontent.com",
    ".localdomain",
    ".local",
    ".internal",
    ".lan",
    ".home.arpa",
];

/// Folders whose folders have the names of users, on every system: a report may tell of a path of another one.
/// In lower case.
const HOMES: &[&str] = &["/home/", "/run/media/", "/media/"];

/// The same on a Mac and on Windows, where such a name often has a space in it; the last is the one before as a
/// text in quotes shows it.
const HOMES_WITH_SPACES: &[&str] = &["/users/", r"\users\", r"\\users\\"];

/// How far the end of a name with spaces is looked for.
const LONGEST_NAME: usize = 64;

/// Names of computers that are no computer's own.
const NAMELESS: &[&str] = &["linux", "localhost", "mac", "windows"];

/// Domains of one word that name nobody's network, and are words of our own sentences too.
const NOBODYS: &[&str] = &[
    "box",
    "domain",
    "home",
    "internal",
    "intranet",
    "lan",
    "local",
    "localdomain",
    "network",
    "workgroup",
];

/// What is known of this computer and its accounts that no report holds.
#[derive(Default)]
pub(super) struct Private {
    home: String,
    user: String,
    /// The computer's names, the longest first.
    computers: Vec<String>,
    /// The network it belongs to, and the ones above that: `eng.example.org`, `example.org`.
    domains: Vec<String>,
    ids: Vec<String>,
}

impl Private {
    /// `device` is the computer's name in the names of conflict copies, `host` its whole host name.
    pub(super) fn new(home: &Path, device: &str, host: &str) -> Self {
        let home = home.to_string_lossy();
        let home = home.trim_end_matches(['/', '\\']);
        let user = home.rsplit(['/', '\\']).next().unwrap_or_default();
        let host = host.trim().trim_matches('.');
        let (label, domain) = host.split_once('.').unwrap_or((host, ""));
        let is_one_of =
            |names: &[&str], name: &str| names.iter().any(|known| known.eq_ignore_ascii_case(name));
        let mut computers: Vec<String> = [host, label, device]
            .into_iter()
            .filter(|name| name.len() > 1 && !is_one_of(NAMELESS, name))
            .map(str::to_owned)
            .collect();
        computers.sort_by_key(|name| std::cmp::Reverse(name.len()));
        computers.dedup();
        let networks = std::iter::successors(Some(domain), |name| {
            name.split_once('.').map(|(_, above)| above)
        });
        let mut domains: Vec<String> = networks
            .filter(|name| name.contains('.'))
            .map(str::to_owned)
            .collect();
        if !domain.contains('.') && domain.len() > 1 && !is_one_of(NOBODYS, domain) {
            domains.push(domain.to_owned());
        }
        Self {
            home: home.to_owned(),
            user: user.to_owned(),
            computers,
            domains,
            ids: Vec::new(),
        }
    }

    /// Adds an id of an account, its drive or its folder.
    pub(super) fn add_id(&mut self, id: &str) {
        // A shorter one would be found in ordinary words; none is.
        if id.len() >= 5 {
            self.ids.push(id.to_owned());
        }
    }

    /// `text` without what no report holds. Applying it again changes nothing that matters.
    pub(super) fn clean(&self, text: &str) -> String {
        let mut text: String = text
            .chars()
            .filter(|&c| c == '\n' || c == '\t' || !is_forbidden_in_name(c))
            .collect();
        for id in &self.ids {
            text = replace_whole(&text, id, ID);
        }
        text = self.without_user(text);
        for name in &self.computers {
            text = replace_whole(&text, name, COMPUTER);
        }
        for domain in &self.domains {
            text = replace_whole_unless(&text, domain, DOMAIN, ends_an_email);
        }
        let mut clean = String::with_capacity(text.len());
        // The word before named a secret, or announced a Google project.
        let (mut secret, mut project) = (false, false);
        for word in text.split_inclusive(char::is_whitespace) {
            let body = word.trim_end();
            if matches!(body, "" | "=" | ":") {
                clean.push_str(word);
                continue;
            }
            let lower = body.to_ascii_lowercase();
            let names_one = SECRET_NAMES.iter().any(|name| lower.contains(name));
            if secret || names_one || is_secret(body, &lower) {
                clean.push_str(REMOVED);
            } else if body.contains("://") {
                clean.push_str(ADDRESS);
            } else if project && is_project_number(body) {
                // One of a sign-in that did not become an account, so its number is not among the ids.
                clean.push_str(ID);
            } else {
                let body = without_server(body);
                let body = runs(&body, |c| ".:-_".contains(c), without_hosts);
                clean.push_str(&runs(&body, |c| "-_!".contains(c), without_ids));
            }
            secret = names_one;
            project = lower == "project";
            clean.push_str(&word[body.len()..]);
        }
        clean
    }

    /// The home folder is `~`, and no path names a user.
    fn without_user(&self, mut text: String) -> String {
        if self.home.len() > 1 {
            // Where `/home` is a link to `/var/home`.
            text = replace_whole(&text, &format!("/var{}", self.home), "~");
            text = replace_whole(&text, &self.home, "~");
            // As a text in quotes shows it.
            text = replace_whole(&text, &self.home.replace('\\', r"\\"), "~");
        }
        if !self.user.is_empty() {
            for separator in ['/', '\\'] {
                let (user, instead) = (
                    format!("{separator}{}", self.user),
                    format!("{separator}{USER}"),
                );
                text = replace_whole(&text, &user, &instead);
            }
        }
        let plain = HOMES.iter().map(|homes| (homes, false));
        let spaced = HOMES_WITH_SPACES.iter().map(|homes| (homes, true));
        for (homes, has_spaces) in plain.chain(spaced) {
            let mut rest = text.as_str();
            let mut clean = String::with_capacity(text.len());
            while let Some(at) = rest.to_ascii_lowercase().find(homes) {
                let (before, name) = rest.split_at(at + homes.len());
                clean.push_str(before);
                let end = end_of_name(name, has_spaces);
                if end > 0 {
                    clean.push_str(USER);
                }
                rest = &name[end..];
            }
            clean.push_str(rest);
            text = clean;
        }
        text
    }
}

/// Where the name of a folder ends that `text` begins with. One that may have spaces goes on to the next part of
/// the path, when there is one near: rather a word too much than half a name.
fn end_of_name(text: &str, has_spaces: bool) -> usize {
    let is_end = |c: char| matches!(c, '/' | '\\' | '"' | '\n');
    if has_spaces
        && let Some(end) = text.find(is_end)
        && !text.starts_with(char::is_whitespace)
        && text[..end].chars().count() <= LONGEST_NAME
    {
        return end;
    }
    text.find(|c: char| is_end(c) || c.is_whitespace())
        .unwrap_or(text.len())
}

/// A word that is a path on a server, as Windows writes one (`\\\\server\\folder`), without the server's name.
fn without_server(word: &str) -> String {
    let start = word.len() - word.trim_start_matches(['"', '\'', '(']).len();
    let (before, path) = word.split_at(start);
    let server = path
        .strip_prefix(r"\\\\")
        .or_else(|| path.strip_prefix(r"\\"));
    let Some(server) = server.filter(|name| name.starts_with(char::is_alphanumeric)) else {
        return word.to_owned();
    };
    let end = server.find('\\').unwrap_or(server.len());
    let slashes = &path[..path.len() - server.len()];
    format!("{before}{slashes}{COMPUTER}{}", &server[end..])
}

/// `text` with `name` replaced wherever it stands for itself, not within a longer word; in upper or lower
/// case.
fn replace_whole(text: &str, name: &str, with: &str) -> String {
    replace_whole_unless(text, name, with, |_| false)
}

/// Whether what follows `before` is the end of an e-mail address: that is part of the account's name, which
/// the user let in.
fn ends_an_email(before: &str) -> bool {
    let word = before.rsplit(char::is_whitespace).next();
    word.is_some_and(|word| word.contains('@'))
}

/// The number of a Google project, as Google's messages give it after the word "project".
fn is_project_number(word: &str) -> bool {
    let number = word.trim_matches(|c: char| c.is_ascii_punctuation());
    number.len() >= 5 && number.bytes().all(|b| b.is_ascii_digit())
}

/// [`replace_whole`], but where `stays` says so of the text before it.
fn replace_whole_unless(
    text: &str,
    name: &str,
    with: &str,
    stays: impl Fn(&str) -> bool,
) -> String {
    let (lower, name) = (text.to_ascii_lowercase(), name.to_ascii_lowercase());
    if name.is_empty() {
        return text.to_owned();
    }
    let mut clean = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(at) = lower[from..].find(&name) {
        let (start, end) = (from + at, from + at + name.len());
        let inside = |one: Option<char>, other: Option<char>| {
            one.is_some_and(char::is_alphanumeric) && other.is_some_and(char::is_alphanumeric)
        };
        let part_of_a_word = inside(lower[..start].chars().next_back(), name.chars().next())
            || inside(name.chars().next_back(), lower[end..].chars().next());
        clean.push_str(&text[from..start]);
        clean.push_str(if part_of_a_word || stays(&text[..start]) {
            &text[start..end]
        } else {
            with
        });
        from = end;
    }
    clean.push_str(&text[from..]);
    clean
}

/// `text` with `replace` asked about each unbroken run of ASCII letters, digits and `more`, and told what
/// stands before it.
fn runs(
    text: &str,
    more: impl Fn(char) -> bool,
    replace: impl Fn(&str, &str) -> Option<&'static str>,
) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || more(c);
    let mut clean = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(first) = text[at..].chars().next() {
        let rest = &text[at..];
        if part(first) {
            let end = rest.find(|c: char| !part(c)).unwrap_or(rest.len());
            let run = &rest[..end];
            clean.push_str(replace(&text[..at], run).unwrap_or(run));
            at += end;
        } else {
            clean.push(first);
            at += first.len_utf8();
        }
    }
    clean
}

/// A word that holds a token, a code or a password.
fn is_secret(word: &str, lower: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || "+/=_-.~*$!%".contains(c);
    word.contains("eyJ")
        || SECRET_PARTS.iter().any(|part| lower.contains(part))
        || word.split(|c: char| !part(c)).any(|run| {
            run.len() >= 40
                && run.contains(['+', '=', '*', '$', '%', '!'])
                && run.contains(|c: char| c.is_ascii_digit())
                && run.contains(|c: char| c.is_ascii_alphabetic())
        })
}

/// Addresses of computers.
fn without_hosts(before: &str, run: &str) -> Option<&'static str> {
    let host = run.trim_end_matches(['.', ':', '-', '_']);
    let is_address = |text: &str| text.len() > 2 && text.parse::<IpAddr>().is_ok();
    let with_port = host.rsplit_once(':').is_some_and(|(host, port)| {
        port.parse::<u16>().is_ok()
            && (is_address(host)
                || host.contains('.') && host.contains(|c: char| c.is_ascii_alphabetic()))
    });
    let lower = host.to_ascii_lowercase();
    // The end of an e-mail address is part of the account's name, which the user let in.
    let known = !before.ends_with('@') && HOST_ENDS.iter().any(|end| lower.ends_with(end));
    (is_address(run) || is_address(host) || with_port || known).then_some(ADDRESS)
}

/// Ids, and what is as random as one.
fn without_ids(_: &str, run: &str) -> Option<&'static str> {
    let run = run.trim_matches(['-', '_', '!']);
    let has = |what: fn(&char) -> bool| run.chars().any(|c| what(&c));
    let (digit, letter) = (has(char::is_ascii_digit), has(char::is_ascii_alphabetic));
    let plain: String = run.chars().filter(char::is_ascii_alphanumeric).collect();
    // `A1B2!345`, `b!x…`: items and drives of OneDrive.
    let of_onedrive = digit && run.contains('!');
    let hex = plain.len() >= 16 && plain.bytes().all(|b| b.is_ascii_hexdigit()) && digit;
    let long_piece = run.split(['-', '_', '!']).any(|piece| {
        piece.len() >= 20
            && piece.contains(|c: char| c.is_ascii_digit())
            && piece.contains(|c: char| c.is_ascii_alphabetic())
    });
    // How often a letter follows a digit or a small letter a large one: often in what is random, rarely in
    // what a person writes.
    let kind = |c: u8| (c.is_ascii_digit(), c.is_ascii_uppercase());
    let changes = plain
        .as_bytes()
        .windows(2)
        .filter(|pair| kind(pair[0]) != kind(pair[1]))
        .count();
    let random =
        changes * 4 >= plain.len() && letter && (run.len() >= 40 || run.len() >= 25 && digit);
    (of_onedrive || hex || long_piece || random).then_some(ID)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn private() -> Private {
        let mut private = Private::new(Path::new("/home/anna"), "annas-laptop", "annas-laptop\n");
        private.add_id("ROOT1");
        private
    }

    #[test]
    fn what_names_a_person_or_a_computer_is_replaced() {
        for (text, clean) in [
            ("/home/anna/OneDrive/a b.txt", "~/OneDrive/a b.txt"),
            ("/var/home/anna", "~"),
            ("/home/annabel/x", "/home/[user]/x"),
            ("on /run/media/anna/Disk", "on /run/media/[user]/Disk"),
            ("/mnt/anna/x", "/mnt/[user]/x"),
            ("the /home/ folder", "the /home/ folder"),
            ("report-Annas-Laptop.docx", "report-[computer].docx"),
            ("root1 and ROOT12", "[id] and ROOT12"),
            (
                "connect to 10.1.2.3:443 failed",
                "connect to [address] failed",
            ),
            ("from 192.168.0.7.", "from [address]"),
            ("at fe80::1ff:fe23:4567:890a", "at [address]"),
            ("proxy.example.com:8080 said no", "[address] said no"),
            ("host nas.local", "host [address]"),
            ("https://contoso.sharepoint.com/x?a=b no", "[address] no"),
            ("contoso-my.sharepoint.com", "[address]"),
        ] {
            assert_eq!(private().clean(text), clean, "{text}");
        }
    }

    #[test]
    fn a_path_of_windows_or_of_a_mac_names_nobody_either() {
        let windows = Private::new(Path::new(r"C:\Users\Anna Smith"), "", "");
        for (text, clean) in [
            (
                r"C:\Users\Anna Smith\OneDrive\a b.txt",
                r"~\OneDrive\a b.txt",
            ),
            (r"\\?\c:\users\anna smith\x", r"\\?\~\x"),
            ("\"C:\\\\Users\\\\Anna Smith\\\\x\" is", "\"~\\\\x\" is"),
            (r"C:\Users\ANNASM~1\AppData\x", r"C:\Users\[user]\AppData\x"),
            (r"C:\Users\Bob B. Jones\x y", r"C:\Users\[user]\x y"),
            (
                "\"D:\\\\Users\\\\Bob Jones\\\\x\"",
                "\"D:\\\\Users\\\\[user]\\\\x\"",
            ),
            (r"in C:\Users\bob now", r"in C:\Users\[user] now"),
            (r"D:\Backup\Anna Smith\x", r"D:\Backup\[user]\x"),
            (r"on \\nas-anna\files\x", r"on \\[computer]\files\x"),
            (
                r"C:\Program Files\Asya Drive",
                r"C:\Program Files\Asya Drive",
            ),
        ] {
            assert_eq!(windows.clean(text), clean, "{text}");
            assert_eq!(windows.clean(clean), clean, "{clean}");
        }
        let mac = Private::new(Path::new("/Users/anna"), "annas-mac", "Annas-Mac.local");
        for (text, clean) in [
            ("/Users/anna/OneDrive/x", "~/OneDrive/x"),
            ("/Users/bob jones/x", "/Users/[user]/x"),
            ("on Annas-Mac.local", "on [computer]"),
            ("the /Users/ folder", "the /Users/ folder"),
        ] {
            assert_eq!(mac.clean(text), clean, "{text}");
        }
    }

    #[test]
    fn ids_are_replaced() {
        for id in [
            "11111111-2222-3333-4444-555555555555",
            "0123456789abcdef",
            "0A1B2C3D4E5F6A7B!123",
            "b!AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdEfGhIjKlMnOpQrStUvWx",
            "01BYE5RZ6QN3ZWBTUFOFD3GSPGOHDJD36K",
            "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms",
            "100000000000000001234",
        ] {
            let text = private().clean(&format!("item {id}, gone"));
            assert!(text == format!("item {ID}, gone") || text == format!("item {REMOVED} gone"));
        }
    }

    #[test]
    fn secrets_are_removed() {
        for secret in [
            "eyJhbGciOi.eyJzdWIi.c2ln",
            "M.C5xx_BAY.0.U.-Cq!xyz*abc$$",
            "ya29.a0AbCd",
            "1//0abcdef",
            "GOCSPX-abc",
            "http://127.0.0.1:1234/?code=abc&state=def",
            "code=0.AXoA",
            "https://x.example/?tempauth=v1.abc",
        ] {
            let text = private().clean(&format!("got {secret} here"));
            assert!(!text.contains(secret), "{text}");
            assert!(
                text.starts_with("got [") && text.ends_with(" here"),
                "{text}"
            );
        }
        assert_eq!(
            private().clean("Authorization: Bearer short and"),
            "[removed] [removed] [removed] and"
        );
        assert_eq!(
            private().clean("\"refresh_token\" : \"short\" x"),
            "[removed] : [removed] x"
        );
    }

    /// What a report is for stays, and so do names, which the user let in.
    #[test]
    fn what_helps_stays() {
        for text in [
            "HTTP status 503: itemNotFound",
            "The password store is locked at 12:30:45",
            "Documents/Invoice-2026-03-Contoso-Ltd-final.pdf",
            "IMG-20260312-WA0001.jpg Screenshot_20261229.png",
            "anna@example.com user@contoso.onmicrosoft.com",
            "No space left on device (os error 28)",
            "\"Größe\" → ünïcode",
            "AADSTS700082 io.github.dogusp.AsyaDrive 7.3.11",
        ] {
            assert_eq!(private().clean(text), text);
        }
    }

    #[test]
    fn a_whole_host_name_names_no_organisation() {
        let host = "work-pc.Eng.example.org";
        let private = Private::new(Path::new("/home/anna"), "work-pc", host);
        for (text, clean) in [
            ("on work-pc.eng.example.org: no", "on [computer]: no"),
            ("a (conflict, work-pc).md", "a (conflict, [computer]).md"),
            ("files.eng.example.org said", "files.[domain] said"),
            ("ask www.example.org, please", "ask www.[domain], please"),
            ("not-example.organic", "not-example.organic"),
            // The account's name, which the user let in.
            (
                "anna@example.org anna@eng.example.org",
                "anna@example.org anna@eng.example.org",
            ),
        ] {
            assert_eq!(private.clean(text), clean, "{text}");
        }
        // The name in conflict copies leaves out what a file name cannot hold.
        let private = Private::new(Path::new("/home/anna"), "annaspc", "anna's+pc");
        assert_eq!(
            private.clean("on anna's+pc, annaspc"),
            "on [computer], [computer]"
        );
        // A network of one word: whose it is, or a word of ours.
        let private = Private::new(Path::new("/home/anna"), "pc", "pc.contoso");
        assert_eq!(
            private.clean("at pc.contoso, nas.contoso"),
            "at [computer], nas.[domain]"
        );
        let private = Private::new(Path::new("/home/anna"), "pc", "pc.home");
        assert_eq!(
            private.clean("pc.home: no home folder"),
            "[computer]: no home folder"
        );
    }

    /// Of a sign-in that failed no account knows the project.
    #[test]
    fn the_number_of_a_project_is_known_by_the_word_before_it() {
        for (text, clean) in [
            (
                "used in project 123456789012 before",
                "used in project [id] before",
            ),
            ("Project 123456789012.", "Project [id]"),
            ("project 2026 and 123456", "project 2026 and 123456"),
        ] {
            assert_eq!(private().clean(text), clean, "{text}");
        }
    }

    #[test]
    fn a_computer_without_a_name_changes_no_words() {
        for host in ["", "Linux", "localhost.", "\n"] {
            let private = Private::new(Path::new("/"), "Linux", host);
            assert_eq!(private.clean("a / on Linux"), "a / on Linux", "{host:?}");
        }
        assert_eq!(Private::default().clean("a b"), "a b");
    }

    proptest! {
        #[test]
        fn no_token_of_ours_or_like_ours_stays(
            token in "[A-Za-z0-9_-]{43,120}",
            before in "[ -~]{0,20}",
            after in "[ -~]{0,20}",
        ) {
            let text = private().clean(&format!("{before} {token} {after}"));
            prop_assert!(!text.contains(&token), "{text}");
        }

        #[test]
        fn any_text_can_be_cleaned(text in "\\PC{0,200}") {
            let clean = private().clean(&text);
            prop_assert!(!clean.contains("/home/anna/"));
        }
    }
}

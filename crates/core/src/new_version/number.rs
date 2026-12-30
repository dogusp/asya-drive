//! Versions as Semantic Versioning 2.0.0 writes and orders them.

use std::cmp::Ordering;

use asya_drive_ipc::types::VERSION_MAX;

/// A version, such as `1.10.2` or `0.1.0-dev`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Version<'a> {
    /// Major, minor and patch.
    numbers: [u64; 3],
    /// What follows the hyphen: the version comes before the one without it.
    pre_release: Option<&'a str>,
}

/// Whether `text` is only digits, without a zero in front.
fn is_number(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'))
}

/// Whether `text` is one or more identifiers with dots between them.
fn are_identifiers(text: &str) -> bool {
    text.split('.').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

impl<'a> Version<'a> {
    /// Reads all of `text`; `None` when it is no version, or longer than [`VERSION_MAX`].
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        if text.len() > VERSION_MAX {
            return None;
        }
        let (text, build) = match text.split_once('+') {
            Some((text, build)) => (text, Some(build)),
            None => (text, None),
        };
        // What stands for the build says nothing about the order.
        if build.is_some_and(|build| !are_identifiers(build)) {
            return None;
        }
        let (core, pre_release) = match text.split_once('-') {
            Some((core, pre_release)) => (core, Some(pre_release)),
            None => (text, None),
        };
        let is_odd =
            |part: &str| part.bytes().all(|byte| byte.is_ascii_digit()) && !is_number(part);
        if pre_release.is_some_and(|text| !are_identifiers(text) || text.split('.').any(is_odd)) {
            return None;
        }
        let mut parts = core.split('.');
        let mut next = || {
            let part = parts.next().filter(|part| is_number(part))?;
            part.parse().ok()
        };
        let numbers = [next()?, next()?, next()?];
        parts.next().is_none().then_some(Self {
            numbers,
            pre_release,
        })
    }

    /// Which of the two comes first (§11 of the specification). Two that differ only in what stands for the
    /// build are equal.
    pub(super) fn precedence(&self, other: &Self) -> Ordering {
        let pre_release = || match (self.pre_release, other.pre_release) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(ours), Some(theirs)) => identifiers(ours, theirs),
        };
        self.numbers.cmp(&other.numbers).then_with(pre_release)
    }
}

/// The order of two pre-releases: one identifier after the other, and the longer one last.
fn identifiers(ours: &str, theirs: &str) -> Ordering {
    let (mut ours, mut theirs) = (ours.split('.'), theirs.split('.'));
    loop {
        let order = match (ours.next(), theirs.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(ours), Some(theirs)) => match (is_number(ours), is_number(theirs)) {
                // Without zeros in front the longer number is the larger one, however long both are.
                (true, true) => ours.len().cmp(&theirs.len()).then_with(|| ours.cmp(theirs)),
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => ours.cmp(theirs),
            },
        };
        if order.is_ne() {
            return order;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn order(a: &str, b: &str) -> Ordering {
        let read = |text| Version::parse(text).unwrap_or_else(|| panic!("{text}"));
        read(a).precedence(&read(b))
    }

    #[test]
    fn versions_are_ordered_as_the_specification_says() {
        // Its own example, with what this project has around it.
        let ordered = [
            "0.1.0-dev",
            "0.1.0",
            "0.2.0-dev",
            "0.10.0",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-beta.99999999999999999999999",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.2.0",
            "1.10.0",
            "2.0.0",
            "18446744073709551615.0.0",
        ];
        for (a, first) in ordered.iter().enumerate() {
            for (b, second) in ordered.iter().enumerate() {
                assert_eq!(order(first, second), a.cmp(&b), "{first} {second}");
            }
        }
        assert_eq!(order("1.0.0+20270101", "1.0.0+a.b-c"), Ordering::Equal);
        assert_eq!(order("1.0.0-a-b", "1.0.0-a-b+1"), Ordering::Equal);
    }

    #[test]
    fn what_is_no_version_is_refused() {
        for text in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "1.2.3\n",
            "01.2.3",
            "1.02.3",
            "1..3",
            "1.2.x",
            "+1.2.3",
            "1.+2.3",
            "-1.2.3",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3-01",
            "1.2.3-a_b",
            "1.2.3+",
            "1.2.3+a+b",
            "1.2.3/..",
            "1.2.٣",
            "18446744073709551616.0.0",
        ] {
            assert!(Version::parse(text).is_none(), "{text:?}");
        }
        let longest = format!("1.2.3-{}", "a".repeat(VERSION_MAX - 6));
        assert!(Version::parse(&longest).is_some());
        assert!(Version::parse(&format!("{longest}a")).is_none());
    }

    #[test]
    fn this_version_is_one() {
        assert!(Version::parse(env!("CARGO_PKG_VERSION")).is_some());
    }

    proptest! {
        #[test]
        fn any_text_is_read_without_panicking(text in ".{0,80}") {
            let _ = Version::parse(&text);
        }

        #[test]
        fn the_order_is_the_same_from_both_sides(
            a in "[0-2]\\.[0-2]\\.[0-2](-[a-c1-3]{1,2}(\\.[a-c1-3]{1,2})?)?",
            b in "[0-2]\\.[0-2]\\.[0-2](-[a-c1-3]{1,2}(\\.[a-c1-3]{1,2})?)?",
            c in "[0-2]\\.[0-2]\\.[0-2](-[a-c1-3]{1,2}(\\.[a-c1-3]{1,2})?)?",
        ) {
            prop_assert_eq!(order(&a, &b), order(&b, &a).reverse());
            prop_assert_eq!(order(&a, &b).is_eq(), a == b);
            if order(&a, &b).is_lt() && order(&b, &c).is_lt() {
                prop_assert!(order(&a, &c).is_lt());
            }
        }
    }
}

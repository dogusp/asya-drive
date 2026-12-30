//! Sizes and times as the window writes them (DESIGN §14): English whatever the system locale,
//! sizes 1024-based and rounded by what the figure means, times in the system's 12 or 24 hour
//! clock.

/// How a size is rounded, by what the figure means (DESIGN §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// Space used and space free: never more than there is.
    Down,
    /// Totals: a plan's size, a file's size. Half away from zero.
    Nearest,
    /// An amount over a limit: never less than has to go.
    Up,
}

const UNITS: [(&str, u32); 5] = [("KB", 10), ("MB", 20), ("GB", 30), ("TB", 40), ("PB", 50)];

/// `bytes` as "512 bytes", "1.2 MB", "312 GB", "1 TB".
#[must_use]
pub fn size(bytes: u64, rounding: Rounding) -> String {
    if bytes < 1024 {
        return if bytes == 1 {
            "1 byte".to_owned()
        } else {
            format!("{} bytes", thousands(bytes))
        };
    }
    let mut unit = UNITS
        .iter()
        .rposition(|(_, shift)| bytes >> shift > 0)
        .unwrap_or(0);
    // Tenths below ten of the unit, whole ones from there; a trailing ".0" is dropped.
    let divided = |numerator: u128, shift: u32| -> u128 {
        let unit = 1_u128 << shift;
        match rounding {
            Rounding::Down => numerator / unit,
            Rounding::Nearest => (numerator + unit / 2) / unit,
            Rounding::Up => numerator.div_ceil(unit),
        }
    };
    let shift = UNITS[unit].1;
    let bytes = u128::from(bytes);
    if bytes < 10_u128 << shift {
        let tenths = divided(bytes * 10, shift);
        let (whole, tenth) = (tenths / 10, tenths % 10);
        let name = UNITS[unit].0;
        return if tenth == 0 {
            format!("{whole} {name}")
        } else {
            format!("{whole}.{tenth} {name}")
        };
    }
    let mut whole = divided(bytes, shift);
    if whole >= 1024 && unit + 1 < UNITS.len() {
        whole = 1;
        unit += 1;
    }
    // At most 2^64 / 2^50, far inside `u64`.
    let whole = u64::try_from(whole).unwrap_or(u64::MAX);
    format!("{} {}", thousands(whole), UNITS[unit].0)
}

/// `number` with "," between its thousands.
#[must_use]
pub fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// A moment on the wall clock where the user is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalTime {
    /// The year.
    pub year: i32,
    /// The month, 1 to 12.
    pub month: i32,
    /// The day of the month, 1 to 31.
    pub day: i32,
    /// The hour, 0 to 23.
    pub hour: i32,
    /// The minute, 0 to 59.
    pub minute: i32,
}

/// What time it is and how the system writes it. The window's is the system's; tests set theirs.
pub trait Clock: std::fmt::Debug + Send + Sync {
    /// Now, in seconds since 1970 (UTC).
    fn now(&self) -> i64;
    /// `seconds` since 1970 where the user is.
    fn local(&self, seconds: i64) -> LocalTime;
    /// The system writes times with a 12 hour clock.
    fn twelve_hour(&self) -> bool;
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The same in full.
const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// "Dec".
fn month(day: LocalTime) -> &'static str {
    usize::try_from(day.month - 1)
        .ok()
        .and_then(|index| MONTHS.get(index))
        .copied()
        .unwrap_or_default()
}

/// "10:24", or "10:24 AM" with a 12 hour clock.
fn time_of_day(time: LocalTime, twelve_hour: bool) -> String {
    if !twelve_hour {
        return format!("{:02}:{:02}", time.hour, time.minute);
    }
    let half = if time.hour < 12 { "AM" } else { "PM" };
    let hour = match time.hour % 12 {
        0 => 12,
        hour => hour,
    };
    format!("{hour}:{:02} {half}", time.minute)
}

/// The day `time` is on, counted from an arbitrary one, so days can be subtracted.
fn day_number(time: LocalTime) -> i64 {
    // The civil calendar with years starting in March, so a leap day ends its year.
    let (year, month) = if time.month > 2 {
        (i64::from(time.year), i64::from(time.month) - 3)
    } else {
        (i64::from(time.year) - 1, i64::from(time.month) + 9)
    };
    365 * year + year.div_euclid(4) - year.div_euclid(100)
        + year.div_euclid(400)
        + (153 * month + 2) / 5
        + i64::from(time.day)
}

/// `{when}` of "Last updated {when}" (DESIGN §5.5, §14): "just now", "2 minutes ago", "1 hour
/// ago", "yesterday at 10:24", "on 12 Dec at 10:24", "on 12 Dec 2025 at 10:24". A time ahead of
/// the clock (it was set back) reads "just now".
#[must_use]
pub fn ago(then: i64, clock: &dyn Clock) -> String {
    let now = clock.now();
    let minutes = now.saturating_sub(then) / 60;
    if minutes < 1 {
        return "just now".to_owned();
    }
    let counted = |count: i64, unit: &str| {
        if count == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{count} {unit}s ago")
        }
    };
    if minutes < 60 {
        return counted(minutes, "minute");
    }
    if minutes < 24 * 60 {
        return counted(minutes / 60, "hour");
    }
    let (today, day) = (clock.local(now), clock.local(then));
    let time = time_of_day(day, clock.twelve_hour());
    if day_number(today) - day_number(day) == 1 {
        return format!("yesterday at {time}");
    }
    let month = month(day);
    if day.year == today.year {
        format!("on {} {month} at {time}", day.day)
    } else {
        format!("on {} {month} {} at {time}", day.day, day.year)
    }
}

/// `{date, time}` of a version of a file (DESIGN §10.1): "15 Dec 2026, 10:24". Always whole, so that two of
/// them can be compared.
#[must_use]
pub fn moment(time: i64, clock: &dyn Clock) -> String {
    let day = clock.local(time);
    format!(
        "{} {} {}, {}",
        day.day,
        month(day),
        day.year,
        time_of_day(day, clock.twelve_hour())
    )
}

/// `{date}` of "This sign-in ends on {date}" (DESIGN §18.6): "12 Dec".
#[must_use]
pub fn day_month(time: i64, clock: &dyn Clock) -> String {
    let day = clock.local(time);
    format!("{} {}", day.day, month(day))
}

/// `{time}` of "Try again after {time}" (DESIGN §7.3): when a wait ends, rounded up to the
/// minute: "10:24" today, "tomorrow at 10:24", "24 Dec at 10:24" on a later day.
#[must_use]
pub fn wait_end(end: i64, clock: &dyn Clock) -> String {
    let end = whole_minute(end);
    let (today, day) = (clock.local(clock.now()), clock.local(end));
    let time = time_of_day(day, clock.twelve_hour());
    match day_number(day) - day_number(today) {
        ..=0 => time,
        1 => format!("tomorrow at {time}"),
        _ => format!("{} {} at {time}", day.day, month(day)),
    }
}

/// `end` rounded up to the minute, so that nobody comes too early.
fn whole_minute(end: i64) -> i64 {
    end.saturating_add(59).div_euclid(60).saturating_mul(60)
}

/// The same after a verb, "Try again {when}" (DESIGN §21.2): "at 10:24", "tomorrow at 10:24", "on 24 Dec at
/// 10:24".
#[must_use]
pub fn when_wait_ends(end: i64, clock: &dyn Clock) -> String {
    let when = wait_end(end, clock);
    let day = |time| day_number(clock.local(time));
    match day(whole_minute(end)) - day(clock.now()) {
        ..=0 => format!("at {when}"),
        1 => when,
        _ => format!("on {when}"),
    }
}

/// `{d MMMM yyyy}` of the day a version was released (DESIGN §21.2): "3 December 2026".
#[must_use]
pub fn full_date(time: i64, clock: &dyn Clock) -> String {
    let day = clock.local(time);
    let month = usize::try_from(day.month - 1)
        .ok()
        .and_then(|index| LONG_MONTHS.get(index))
        .copied()
        .unwrap_or_default();
    format!("{} {month} {}", day.day, day.year)
}

/// How many whole months of the calendar have passed since `then`, where the user is. A month is over on the
/// same day of the next one, or on its last day where it has no such day: from 30 November to 28 February are
/// three. Negative for a time ahead of the clock.
#[must_use]
pub fn months_since(then: i64, clock: &dyn Clock) -> i64 {
    let (now, then) = (clock.local(clock.now()), clock.local(then));
    let first = LocalTime {
        day: 1,
        hour: 0,
        minute: 0,
        ..now
    };
    let next = if now.month == 12 {
        LocalTime {
            year: now.year.saturating_add(1),
            month: 1,
            ..first
        }
    } else {
        LocalTime {
            month: now.month + 1,
            ..first
        }
    };
    let last_day = day_number(next) - day_number(first);
    let months = (i64::from(now.year) - i64::from(then.year)) * 12 + i64::from(now.month)
        - i64::from(then.month);
    let is_whole = i64::from(now.day) >= i64::from(then.day).min(last_day);
    months - i64::from(!is_whole)
}

/// The name proposed for a report (DESIGN §9.5): "asya-drive-diagnostics-2026-12-29.tar.gz".
#[must_use]
pub fn report_name(clock: &dyn Clock) -> String {
    let today = clock.local(clock.now());
    format!(
        "asya-drive-diagnostics-{:04}-{:02}-{:02}.tar.gz",
        today.year, today.month, today.day
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::prelude::*;

    use super::*;

    /// A clock at a fixed moment, in UTC.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct FixedClock {
        pub(crate) now: i64,
        pub(crate) twelve_hour: bool,
    }

    impl Clock for FixedClock {
        fn now(&self) -> i64 {
            self.now
        }

        fn local(&self, seconds: i64) -> LocalTime {
            // Days to a date, the inverse of `day_number` (Howard Hinnant's algorithm).
            let days = seconds.div_euclid(86_400) + 719_468;
            let era = days.div_euclid(146_097);
            let of_era = days.rem_euclid(146_097);
            let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
            let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
            let shifted = (5 * of_year + 2) / 153;
            let day = of_year - (153 * shifted + 2) / 5 + 1;
            let month = if shifted < 10 {
                shifted + 3
            } else {
                shifted - 9
            };
            let year = year_of_era + era * 400 + i64::from(month <= 2);
            let small = |value: i64| i32::try_from(value).unwrap();
            LocalTime {
                year: small(year),
                month: small(month),
                day: small(day),
                hour: small(seconds.rem_euclid(86_400) / 3600),
                minute: small(seconds.rem_euclid(3600) / 60),
            }
        }

        fn twelve_hour(&self) -> bool {
            self.twelve_hour
        }
    }

    /// 2026-12-22 10:24:30 UTC.
    pub(crate) const NOW: i64 = 1_797_935_070;

    pub(crate) fn clock() -> FixedClock {
        FixedClock {
            now: NOW,
            twelve_hour: false,
        }
    }

    #[test]
    fn a_report_is_named_after_its_day() {
        let clock = FixedClock {
            now: 1_767_571_200,
            twelve_hour: true,
        };
        assert_eq!(
            report_name(&clock),
            "asya-drive-diagnostics-2026-01-05.tar.gz"
        );
    }

    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    const TB: u64 = 1 << 40;

    #[test]
    fn sizes_read_as_onedrive_writes_them() {
        for (bytes, text) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (512, "512 bytes"),
            (1023, "1,023 bytes"),
            (KB, "1 KB"),
            (12 * KB, "12 KB"),
            (1_258_291, "1.2 MB"),
            (312 * GB, "312 GB"),
            (1_099_511_627_776, "1 TB"),
            (5_368_709_120, "5 GB"),
            (u64::MAX, "16,384 PB"),
        ] {
            assert_eq!(size(bytes, Rounding::Nearest), text, "{bytes}");
        }
    }

    #[test]
    fn the_figure_s_meaning_decides_the_rounding() {
        let almost = TB - 1;
        assert_eq!(size(almost, Rounding::Down), "1,023 GB");
        assert_eq!(size(almost, Rounding::Nearest), "1 TB");
        assert_eq!(size(almost, Rounding::Up), "1 TB");
        assert_eq!(size(GB + 1, Rounding::Up), "1.1 GB");
        assert_eq!(size(GB + 1, Rounding::Down), "1 GB");
        // 9.96 MB: a rounding that reaches ten drops its decimal.
        let near_ten = 10 * MB - 40 * KB;
        assert_eq!(size(near_ten, Rounding::Nearest), "10 MB");
        assert_eq!(size(near_ten, Rounding::Down), "9.9 MB");
        assert_eq!(size(10 * MB + 512 * KB, Rounding::Nearest), "11 MB");
    }

    #[test]
    fn the_calendar_of_the_tests_is_right() {
        let time = clock().local(NOW);
        assert_eq!(
            (time.year, time.month, time.day, time.hour, time.minute),
            (2026, 12, 22, 10, 24)
        );
    }

    #[test]
    fn times_grow_from_just_now_to_a_date() {
        let clock = clock();
        let minute = 60;
        let hour = 60 * minute;
        let day = 24 * hour;
        for (seconds, text) in [
            (-500, "just now"),
            (0, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (2 * minute, "2 minutes ago"),
            (59 * minute, "59 minutes ago"),
            (hour, "1 hour ago"),
            (23 * hour + 59 * minute, "23 hours ago"),
            (day, "yesterday at 10:24"),
            (day + 10 * hour, "yesterday at 00:24"),
            (day + 11 * hour, "on 20 Dec at 23:24"),
            (10 * day, "on 12 Dec at 10:24"),
            (375 * day, "on 12 Dec 2025 at 10:24"),
        ] {
            assert_eq!(ago(NOW - seconds, &clock), text, "{seconds}");
        }
        let twelve = FixedClock {
            twelve_hour: true,
            ..clock
        };
        assert_eq!(ago(NOW - day, &twelve), "yesterday at 10:24 AM");
        assert_eq!(ago(NOW - day - 10 * hour, &twelve), "yesterday at 12:24 AM");
        assert_eq!(
            ago(NOW - 2 * day + 4 * hour, &twelve),
            "on 20 Dec at 2:24 PM"
        );
    }

    #[test]
    fn a_day_is_named_without_its_year() {
        assert_eq!(day_month(NOW, &clock()), "22 Dec");
        assert_eq!(day_month(NOW + 10 * 86_400, &clock()), "1 Jan");
    }

    #[test]
    fn a_wait_ends_on_the_next_whole_minute() {
        let clock = clock();
        assert_eq!(wait_end(NOW, &clock), "10:25");
        assert_eq!(wait_end(NOW - 30, &clock), "10:24");
        assert_eq!(wait_end(NOW + 3600, &clock), "11:25");
        assert_eq!(wait_end(NOW + 20 * 3600, &clock), "tomorrow at 06:25");
        assert_eq!(wait_end(NOW + 48 * 3600, &clock), "24 Dec at 10:25");
    }

    #[test]
    fn a_wait_says_which_day_it_ends() {
        let clock = clock();
        assert_eq!(when_wait_ends(NOW - 3600, &clock), "at 09:25");
        assert_eq!(when_wait_ends(NOW + 3600, &clock), "at 11:25");
        assert_eq!(when_wait_ends(NOW + 20 * 3600, &clock), "tomorrow at 06:25");
        assert_eq!(
            when_wait_ends(NOW + 48 * 3600, &clock),
            "on 24 Dec at 10:25"
        );
        let twelve = FixedClock {
            twelve_hour: true,
            ..clock
        };
        assert_eq!(when_wait_ends(NOW + 4 * 3600, &twelve), "at 2:25 PM");
    }

    #[test]
    fn a_release_has_its_whole_date() {
        assert_eq!(full_date(NOW, &clock()), "22 December 2026");
        assert_eq!(full_date(NOW + 10 * 86_400, &clock()), "1 January 2027");
    }

    /// Noon of a day, in UTC.
    fn noon(year: i32, month: i32, day: i32) -> i64 {
        let of = |year, month, day| {
            day_number(LocalTime {
                year,
                month,
                day,
                ..LocalTime::default()
            })
        };
        (of(year, month, day) - of(1970, 1, 1)) * 86_400 + 43_200
    }

    #[test]
    fn months_are_counted_by_the_calendar() {
        for (then, now, months) in [
            ((2026, 9, 22), (2026, 12, 21), 2),
            ((2026, 9, 22), (2026, 12, 22), 3),
            ((2026, 12, 22), (2026, 12, 22), 0),
            ((2026, 12, 31), (2027, 1, 1), 0),
            // A month without that day is over on its last one.
            ((2026, 11, 30), (2027, 2, 27), 2),
            ((2026, 11, 30), (2027, 2, 28), 3),
            ((2027, 11, 30), (2028, 2, 28), 2),
            ((2027, 11, 30), (2028, 2, 29), 3),
            ((2026, 8, 31), (2026, 11, 29), 2),
            ((2026, 8, 31), (2026, 11, 30), 3),
            ((2026, 12, 31), (2027, 3, 30), 2),
            ((2026, 12, 31), (2027, 3, 31), 3),
            // The last day of a short month is not the last of a long one.
            ((2027, 2, 28), (2027, 5, 27), 2),
            ((2027, 2, 28), (2027, 5, 28), 3),
            ((2025, 12, 1), (2027, 1, 1), 13),
            // The clock was set back.
            ((2027, 3, 1), (2026, 12, 22), -3),
        ] {
            let (year, month, day) = now;
            let clock = FixedClock {
                now: noon(year, month, day),
                twelve_hour: false,
            };
            let (year, month, day) = then;
            assert_eq!(
                months_since(noon(year, month, day), &clock),
                months,
                "{then:?} to {now:?}"
            );
        }
    }

    /// A clock four hours behind UTC.
    #[derive(Debug)]
    struct West(FixedClock);

    impl Clock for West {
        fn now(&self) -> i64 {
            self.0.now
        }

        fn local(&self, seconds: i64) -> LocalTime {
            self.0.local(seconds - 4 * 3600)
        }

        fn twelve_hour(&self) -> bool {
            self.0.twelve_hour
        }
    }

    #[test]
    fn the_day_is_the_one_where_the_user_is() {
        // Two in the morning of 22 December in UTC.
        let clock = FixedClock {
            now: noon(2026, 12, 22) - 10 * 3600,
            twelve_hour: false,
        };
        let released = noon(2026, 9, 22);
        assert_eq!(months_since(released, &clock), 3);
        assert_eq!(months_since(released, &West(clock)), 2);
        assert_eq!(full_date(clock.now, &West(clock)), "21 December 2026");
    }

    proptest! {
        /// Rounded down never claims more than there is, rounded up never less; and the text
        /// is always a figure of at most four digits and a unit.
        #[test]
        fn a_size_is_short_and_errs_on_the_right_side(bytes in 1024..u64::MAX) {
            let value = |text: &str| -> f64 {
                let (figure, unit) = text.split_once(' ').unwrap();
                let shift = UNITS.iter().find(|(name, _)| *name == unit).unwrap().1;
                figure.replace(',', "").parse::<f64>().unwrap() * f64::from(shift).exp2()
            };
            #[allow(clippy::cast_precision_loss, reason = "compared with a margin")]
            let exact = bytes as f64;
            prop_assert!(value(&size(bytes, Rounding::Down)) <= exact * 1.000_001);
            prop_assert!(value(&size(bytes, Rounding::Up)) >= exact * 0.999_999);
            let nearest = value(&size(bytes, Rounding::Nearest));
            prop_assert!((nearest - exact).abs() <= exact * 0.051);
        }

        #[test]
        fn any_time_can_be_written(then in any::<i64>(), twelve_hour in any::<bool>()) {
            // Within the years a clock can show.
            let then = then % 100_000_000_000;
            let clock = FixedClock { now: NOW, twelve_hour };
            prop_assert!(!ago(then, &clock).is_empty());
            prop_assert!(!wait_end(then, &clock).is_empty());
        }
    }
}

//! Numbers as a person reads them, in the language on screen.

use std::time::Duration;

use crate::i18n::{self, k, t, tf, tn, Lang};

/// Sizes in binary units, like the terminal: `9.0 MiB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if value < 10.0 { 2 } else if value < 100.0 { 1 } else { 0 };
    let number = format!("{value:.digits$}");
    let number = if i18n::current().decimal_comma() { number.replace('.', ",") } else { number };
    format!("{number} {}", UNITS[unit])
}

/// A rough time left: `42 s`, `8 min`, `1 h 05 min`.
pub fn eta(left: Duration) -> String {
    let s = left.as_secs();
    if s < 60 {
        tf("{0} s", &[&s.max(1)])
    } else if s < 3600 {
        tf("{0} min", &[&s.div_ceil(60)])
    } else {
        tf("{0} h {1} min", &[&(s / 3600), &format!("{:02}", (s % 3600) / 60)])
    }
}

/// How long something took: `45 s`, `12 min`, `1 h 05 min`.
pub fn took(seconds: u64) -> String {
    if seconds < 60 {
        tf("{0} s", &[&seconds.max(1)])
    } else if seconds < 3600 {
        tf("{0} min", &[&((seconds + 30) / 60)])
    } else {
        tf("{0} h {1} min", &[&(seconds / 3600), &format!("{:02}", (seconds % 3600) / 60)])
    }
}

/// How long ago: `just now`, `12 min ago`, `3 h ago`, `yesterday`, `4 days ago`.
pub fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => t("just now").to_string(),
        60..3600 => tf("{0} min ago", &[&(seconds / 60)]),
        3600..86_400 => tf("{0} h ago", &[&(seconds / 3600)]),
        86_400..172_800 => t("yesterday").to_string(),
        _ => tn(seconds / 86_400, "1 day ago", "{0} days ago", &[]),
    }
}

/// How long something took, to the second: `1 s`, `1 min 01 s`,
/// `16 min 37 s`, `1 h 05 min 12 s`.
pub fn took_exactly(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if h > 0 {
        tf("{0} h {1} min {2} s", &[&h, &format!("{m:02}"), &format!("{s:02}")])
    } else if m > 0 {
        tf("{0} min {1} s", &[&m, &format!("{s:02}")])
    } else {
        tf("{0} s", &[&s.max(1)])
    }
}

/// A moment, in this computer's time zone.
pub fn local(secs: u64) -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp(secs as i64, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
}

/// `Dec 15, 2026, 9:14 PM`: the day and the time of a transfer.
pub fn day_and_time<Tz: chrono::TimeZone>(at: &chrono::DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    at.format_localized(t(k("%b %-d, %Y, %-I:%M %p")), locale()).to_string()
}

/// chrono's names of months and days for the language on screen.
fn locale() -> chrono::Locale {
    match i18n::current() {
        Lang::En => chrono::Locale::en_US,
        Lang::Es => chrono::Locale::es_ES,
        Lang::Pt => chrono::Locale::pt_BR,
        Lang::Fr => chrono::Locale::fr_FR,
        Lang::De => chrono::Locale::de_DE,
        Lang::It => chrono::Locale::it_IT,
        Lang::Ru => chrono::Locale::ru_RU,
        Lang::Zh => chrono::Locale::zh_CN,
        Lang::Ja => chrono::Locale::ja_JP,
    }
}

/// `Dec 15, 9:14:02 PM`, with the year only when it is not `this_year`.
pub fn moment<Tz: chrono::TimeZone>(at: &chrono::DateTime<Tz>, this_year: i32) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike;
    if at.year() == this_year {
        at.format_localized(t(k("%b %-d, %-I:%M:%S %p")), locale()).to_string()
    } else {
        at.format_localized(t(k("%b %-d, %Y, %-I:%M:%S %p")), locale()).to_string()
    }
}

/// `n file` or `n files`.
pub fn files(n: u64) -> String {
    tn(n, "1 file", "{0} files", &[])
}

/// Share of `total` held, from 0 to 1. An empty transfer is complete.
pub fn fraction(have: u64, total: u64) -> f32 {
    if total == 0 {
        1.0
    } else {
        (have as f64 / total as f64).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_the_terminal() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.00 KiB");
        assert_eq!(bytes(9 * 1024 * 1024 + 123), "9.00 MiB");
        assert_eq!(bytes(98_400_000_000), "91.6 GiB");
        assert_eq!(bytes(500 * 1024 * 1024 * 1024), "500 GiB");
    }

    #[test]
    fn time_left_is_rounded_up() {
        assert_eq!(eta(Duration::from_millis(300)), "1 s");
        assert_eq!(eta(Duration::from_secs(61)), "2 min");
        assert_eq!(eta(Duration::from_secs(3600 + 5 * 60)), "1 h 05 min");
    }

    #[test]
    fn times_taken_and_ago() {
        assert_eq!(took(0), "1 s");
        assert_eq!(took(45), "45 s");
        assert_eq!(took(29 * 60 + 40), "30 min");
        assert_eq!(took(3600 + 5 * 60), "1 h 05 min");
        assert_eq!(ago(10), "just now");
        assert_eq!(ago(12 * 60), "12 min ago");
        assert_eq!(ago(3 * 3600), "3 h ago");
        assert_eq!(ago(30 * 3600), "yesterday");
        assert_eq!(ago(4 * 86_400), "4 days ago");
    }

    #[test]
    fn exact_times_and_moments() {
        assert_eq!(took_exactly(0), "1 s");
        assert_eq!(took_exactly(61), "1 min 01 s");
        assert_eq!(took_exactly(16 * 60 + 37), "16 min 37 s");
        assert_eq!(took_exactly(3600 + 5 * 60 + 12), "1 h 05 min 12 s");
        let zone = chrono::FixedOffset::west_opt(6 * 3600).unwrap();
        // 2026-12-16 03:14:02 UTC is 9:14:02 PM the day before, six hours west.
        let at = chrono::DateTime::from_timestamp(1_797_390_842, 0).unwrap().with_timezone(&zone);
        assert_eq!(day_and_time(&at), "Dec 15, 2026, 9:14 PM");
        assert_eq!(moment(&at, 2026), "Dec 15, 9:14:02 PM");
        assert_eq!(moment(&at, 2027), "Dec 15, 2026, 9:14:02 PM");
    }

    #[test]
    fn counts_and_shares() {
        assert_eq!(files(1), "1 file");
        assert_eq!(files(6), "6 files");
        assert_eq!(fraction(0, 0), 1.0);
        assert_eq!(fraction(5, 10), 0.5);
        assert_eq!(fraction(20, 10), 1.0);
    }
}

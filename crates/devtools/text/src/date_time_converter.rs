//! `date-time-converter`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool};

use jiff::SignedDuration;
use jiff::civil::{Date, DateTime, Time};
use jiff::fmt::strtime;
use regex::Regex;

pub(crate) const DATE_FORMATS: &[&str] = &[
    "auto",
    "iso8601",
    "iso9075",
    "rfc3339",
    "rfc7231",
    "unix",
    "timestamp",
    "utc",
    "mongo",
    "excel",
];

pub(crate) fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

/// ponytail: the it-tools ISO 8601 regex leans on backreferences (`\3`, `\17`)
/// to force consistent separators; the Rust engine has none, so this variant
/// accepts a mixed `2016-0201` too. Upgrade path: hand-rolled scanner.
pub(crate) fn is_iso8601(s: &str) -> bool {
    re(r"^[+-]?\d{4}(-?(0[1-9]|1[0-2])(-?(0[1-9]|[12]\d|3[01]))?)?([T ](([01]\d|2[0-3])(:?[0-5]\d(:?[0-5]\d([.,]\d+)?)?)?)([zZ]|[+-]([01]\d|2[0-3])(:?[0-5]\d)?)?)?$")
        .is_match(s)
}

pub(crate) fn is_iso9075(s: &str) -> bool {
    re(r"^([0-9]{4})-([0-9]{2})-([0-9]{2}) ([0-9]{2}):([0-9]{2}):([0-9]{2})(\.[0-9]{1,6})?(([+-])([0-9]{2}):([0-9]{2})|Z)?$")
        .is_match(s)
}

pub(crate) fn is_rfc3339(s: &str) -> bool {
    re(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})(\.[0-9]{1,9})?(([+-])([0-9]{2}):([0-9]{2})|Z)$")
        .is_match(s)
}

pub(crate) fn is_rfc7231(s: &str) -> bool {
    re(r"^[A-Za-z]{3},\s[0-9]{2}\s[A-Za-z]{3}\s[0-9]{4}\s[0-9]{2}:[0-9]{2}:[0-9]{2}\sGMT$")
        .is_match(s)
}

pub(crate) fn is_unix_timestamp(s: &str) -> bool {
    re(r"^[0-9]{1,10}$").is_match(s)
}

pub(crate) fn is_timestamp(s: &str) -> bool {
    re(r"^[0-9]{1,13}$").is_match(s)
}

pub(crate) fn is_mongo_object_id(s: &str) -> bool {
    re(r"^[0-9a-fA-F]{24}$").is_match(s)
}

pub(crate) fn is_excel_format(s: &str) -> bool {
    re(r"^-?\d+(\.\d+)?$").is_match(s)
}

/// it-tools: `new Date(s).toUTCString() === s`.
pub(crate) fn is_utc_date_string(s: &str) -> bool {
    parse_rfc7231(s)
        .map(|d| format_rfc7231(d) == s)
        .unwrap_or(false)
}

pub(crate) fn date_to_excel_format(ms: i64) -> String {
    format!("{}", ms as f64 / 86_400_000.0 + 25569.0)
}

pub(crate) fn excel_format_to_ms(excel: f64) -> i64 {
    // JS `new Date(x)` truncates toward zero, and so does `as i64`.
    ((excel - 25569.0) * 86400.0 * 1000.0) as i64
}

/// Now, in UTC. Every `DateTime` in this crate is UTC.
pub(crate) fn utc_now() -> DateTime {
    jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .datetime()
}

pub(crate) fn format_rfc7231(dt: DateTime) -> String {
    dt.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

pub(crate) fn parse_rfc7231(s: &str) -> anyhow::Result<DateTime> {
    Ok(DateTime::strptime("%a, %d %b %Y %H:%M:%S GMT", s)?)
}

pub(crate) fn from_ms(ms: i64) -> anyhow::Result<DateTime> {
    utc_from_millis(ms).ok_or_else(|| anyhow::anyhow!("timestamp out of range"))
}

/// A date and time with an offset, moved to UTC.
fn parse_with_offset(format: &str, s: &str) -> Option<DateTime> {
    let parsed = strtime::parse(format, s).ok()?;
    let offset = SignedDuration::from_secs(parsed.offset()?.seconds().into());
    parsed.to_datetime().ok()?.checked_sub(offset).ok()
}

/// `23.12.2026`, `23.12.2026 14:30`, with a comma or seconds if they are there.
fn parse_german(s: &str) -> Option<DateTime> {
    let s = s.replace(',', " ");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Ok(date) = Date::strptime("%d.%m.%Y", &s) {
        return Some(date.to_datetime(Time::midnight()));
    }
    ["%d.%m.%Y %H:%M:%S", "%d.%m.%Y %H:%M"]
        .iter()
        .find_map(|f| DateTime::strptime(f, &s).ok())
}

pub(crate) fn parse_iso_like(s: &str) -> anyhow::Result<DateTime> {
    let s = s.trim();
    // Normalise a trailing Z and the ISO 9075 space separator so one code path
    // covers ISO 8601, ISO 9075 and RFC 3339.
    let mut norm = s.replace([' ', 't'], "T").replace(',', ".");
    if norm.ends_with('Z') || norm.ends_with('z') {
        norm.truncate(norm.len() - 1);
        norm.push_str("+00:00");
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y%m%dT%H%M%S%.f", "%Y-%m-%dT%H:%M"] {
        // The offset with and without its colon.
        for offset in ["%:z", "%z"] {
            if let Some(dt) = parse_with_offset(&format!("{f}{offset}"), &norm) {
                return Ok(dt);
            }
        }
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y%m%dT%H%M%S",
        "%Y%m%dT%H%M",
    ] {
        if let Ok(dt) = DateTime::strptime(f, &norm) {
            return Ok(dt);
        }
    }
    for f in ["%Y-%m-%d", "%Y%m%d"] {
        if let Ok(d) = Date::strptime(f, &norm) {
            return Ok(d.to_datetime(Time::midnight()));
        }
    }
    // Year-only (`2016`) and year-month (`2016-02`) forms.
    let ym = match norm.split_once('-') {
        Some((y, m)) => (y.parse::<i16>().ok(), m.parse::<i8>().ok()),
        None => (norm.parse::<i16>().ok(), Some(1)),
    };
    if let (Some(y), Some(m)) = ym
        && let Ok(d) = Date::new(y, m, 1)
    {
        return Ok(d.to_datetime(Time::midnight()));
    }
    anyhow::bail!("`{s}` is not a recognisable date")
}

pub(crate) type DateMatcher = fn(&str) -> bool;

pub(crate) fn detect_date_format(s: &str) -> Option<&'static str> {
    // Order mirrors the it-tools format list, first match wins.
    let checks: &[(&str, DateMatcher)] = &[
        ("iso8601", is_iso8601),
        ("iso9075", is_iso9075),
        ("rfc3339", is_rfc3339),
        ("rfc7231", is_rfc7231),
        ("unix", is_unix_timestamp),
        ("timestamp", is_timestamp),
        ("utc", is_utc_date_string),
        ("mongo", is_mongo_object_id),
        ("excel", is_excel_format),
    ];
    checks.iter().find(|(_, f)| f(s)).map(|(n, _)| *n)
}

pub(crate) fn parse_date(format: &str, s: &str) -> anyhow::Result<DateTime> {
    let s = s.trim();
    match format {
        "unix" => from_ms(s.parse::<i64>()? * 1000),
        "timestamp" => from_ms(s.parse::<i64>()?),
        "mongo" => {
            if !is_mongo_object_id(s) {
                anyhow::bail!("`{s}` is not a 24-character hex ObjectID");
            }
            from_ms(i64::from_str_radix(&s[0..8], 16)? * 1000)
        }
        "excel" => {
            from_ms(excel_format_to_ms(s.parse::<f64>().map_err(|_| {
                anyhow::anyhow!("`{s}` is not an Excel serial date")
            })?))
        }
        "rfc7231" | "utc" => parse_rfc7231(s),
        "iso8601" | "iso9075" | "rfc3339" => parse_iso_like(s),
        "auto" => {
            if let Some(dt) = parse_german(s) {
                return Ok(dt);
            }
            let detected = detect_date_format(s)
                .ok_or_else(|| anyhow::anyhow!("cannot detect the format of `{s}`"))?;
            parse_date(detected, s)
        }
        other => anyhow::bail!("unknown date format `{other}`"),
    }
}

/// Every format at once, in the order of the `.vue`'s `formats` array and with
/// its labels — the page is a list of readonly rows, not a pick-one converter.
/// Each row carries its own error so an unrepresentable one (a pre-epoch date
/// has no ObjectID) does not blank the other nine.
pub(crate) fn render_all_date_formats(dt: DateTime) -> String {
    let ms = utc_to_millis(dt);
    let secs = ms.div_euclid(1000);
    [
        row(
            "JS locale date string",
            Ok(dt
                .strftime("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)")
                .to_string()),
        ),
        row(
            "ISO 8601",
            Ok(dt.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string()),
        ),
        row("ISO 9075", Ok(dt.strftime("%Y-%m-%d %H:%M:%S").to_string())),
        row(
            "RFC 3339",
            Ok(dt.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()),
        ),
        row("RFC 7231", Ok(format_rfc7231(dt))),
        row("Unix timestamp", Ok(secs.to_string())),
        row("Timestamp", Ok(ms.to_string())),
        row("UTC format", Ok(format_rfc7231(dt))),
        row(
            "Mongo ObjectID",
            if secs < 0 {
                Err(anyhow::anyhow!("no ObjectID before the unix epoch"))
            } else {
                Ok(format!("{secs:x}0000000000000000"))
            },
        ),
        row("Excel date/time", Ok(date_to_excel_format(ms))),
    ]
    .concat()
}

/// Empty input shows *now* in every format, exactly as the `.vue` does
/// (`if (!inputDate.value) return now.value`) — hence the tool's entry in the
/// property suite's `NONDETERMINISTIC` list.
pub(crate) fn date_time_converter(args: &Args) -> anyhow::Result<String> {
    let id = "date-time-converter";
    let input = a(args, id, "date").trim();
    let dt = if input.is_empty() {
        utc_now()
    } else {
        parse_date(a(args, id, "format"), input)?
    };
    Ok(render_all_date_formats(dt))
}

pub static TOOL: Tool = Tool {
    id: "date-time-converter",
    name: "Date-time converter",
    description: "Convert date and time between ISO 8601, ISO 9075, RFC 3339, RFC 7231, unix, UTC, Mongo ObjectID and Excel formats.",
    category: Category::Converter,
    keywords: &[
        "date",
        "time",
        "converter",
        "iso",
        "rfc",
        "unix",
        "timestamp",
        "mongo",
        "objectid",
        "excel",
        "utc",
    ],
    fields: &[
        Field::text("date", "Date string"),
        Field::select("format", "Input format", DATE_FORMATS, "auto"),
    ],
    kind: Kind::Pure,
    run: date_time_converter,
};

#[cfg(test)]
mod german_tests {
    use super::*;

    #[test]
    fn a_german_date_is_recognised() {
        for (text, iso) in [
            ("23.12.2026", "2026-12-23T00:00:00"),
            ("1.2.2026 9:05", "2026-02-01T09:05:00"),
            ("23.12.2026, 14:30:15", "2026-12-23T14:30:15"),
        ] {
            assert_eq!(parse_date("auto", text).unwrap().to_string(), iso, "{text}");
        }
        for bad in ["32.12.2026", "1.2.3.4", "12.2026"] {
            assert!(parse_german(bad).is_none(), "{bad}");
        }
    }
}

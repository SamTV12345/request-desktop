//! `week-numbers-converter`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool};
use anyhow::{Context, Result};
use jiff::ToSpan as _;

// it-tools PR #1336.

pub(crate) fn week_numbers(a: &Args) -> Result<String> {
    let raw = s(a, "date", "").trim();
    let date = if raw.is_empty() {
        jiff::Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .date()
    } else {
        jiff::civil::Date::strptime("%Y-%m-%d", raw)
            .with_context(|| format!("expected a date as YYYY-MM-DD, got {raw:?}"))?
    };
    let iso = date.iso_week_date();
    // The week can reach past the last date there is.
    let monday = date
        .checked_sub(i64::from(date.weekday().to_monday_zero_offset()).days())
        .context("that week is out of range")?;
    let sunday = monday
        .checked_add(6.days())
        .context("that week is out of range")?;
    let weeks_in_year = iso.weeks_in_year();

    Ok(format!(
        "date: {date} ({})\nISO week: {}-W{:02}\nweek starts: {monday}\nweek ends: {sunday}\n\
         day of year: {} of {}\nquarter: Q{}\nweeks in {}: {weeks_in_year}\n",
        date.strftime("%a"),
        iso.year(),
        iso.week(),
        date.day_of_year(),
        date.days_in_year(),
        (date.month() - 1) / 3 + 1,
        iso.year(),
    ))
}

pub static TOOL: Tool = Tool {
    id: "week-numbers-converter",
    name: "Week number converter",
    description: "ISO week number, week bounds, day of year and quarter for a date.",
    category: Category::Measurement,
    keywords: &[
        "week",
        "iso",
        "calendar",
        "date",
        "quarter",
        "kalenderwoche",
    ],
    fields: &[Field::text("date", "Date (YYYY-MM-DD, blank = today)")],
    kind: Kind::Pure,
    run: week_numbers,
};

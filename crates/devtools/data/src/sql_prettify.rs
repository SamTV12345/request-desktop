//! `sql-prettify`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool, arg};
use anyhow::{Result, bail};

pub(crate) fn sql_prettify(args: &Args) -> Result<String> {
    let t = &TOOLS[18];
    let input = arg(args, t, "input");
    if input.trim().is_empty() {
        bail!("no SQL input");
    }
    let opts = sqlformat::FormatOptions {
        indent: sqlformat::Indent::Spaces(num(args, t, "indent")?.clamp(1, 16) as u8),
        uppercase: match arg(args, t, "keywordCase") {
            "lower" => Some(false),
            "preserve" => None,
            _ => Some(true),
        },
        ..Default::default()
    };
    Ok(join_between(&sqlformat::format(
        input,
        &sqlformat::QueryParams::None,
        &opts,
    )))
}

/// Put `BETWEEN 1 AND 2` back on one line.
///
/// The formatter breaks before every `AND`, and this one is no condition of its
/// own: broken up, it reads as if `2` were one. Strings, quoted names and comments
/// are passed over untouched.
fn join_between(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut rest = sql;
    let mut open = 0usize;
    while let Some(c) = rest.chars().next() {
        let len = if matches!(c, '\'' | '"' | '`') {
            // A doubled quote ends one literal and starts the next, which comes
            // to the same thing here.
            rest[1..].find(c).map_or(rest.len(), |i| i + 2)
        } else if rest.starts_with("--") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |i| i + 2)
        } else if c.is_alphanumeric() || c == '_' {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            open += usize::from(rest[..len].eq_ignore_ascii_case("between"));
            len
        } else if c == '\n' && open > 0 {
            let next = rest.trim_start();
            let gap = rest.len() - next.len();
            let and = next.get(..3).is_some_and(|w| w.eq_ignore_ascii_case("and"))
                && next[3..].starts_with(char::is_whitespace);
            if and {
                open -= 1;
                out.push(' ');
                rest = next;
                continue;
            }
            gap
        } else {
            if c == ';' {
                open = 0;
            }
            c.len_utf8()
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

pub static TOOL: Tool = Tool {
    id: "sql-prettify",
    name: "SQL prettify and format",
    description: "Indent and normalise the keyword case of a SQL query.",
    category: Category::Development,
    keywords: &["sql", "format", "prettify", "query"],
    fields: &[
        Field::area("input", "SQL query"),
        Field::select(
            "keywordCase",
            "Keyword case",
            &["upper", "lower", "preserve"],
            "upper",
        ),
        Field::number("indent", "Indent size", "2"),
    ],
    kind: Kind::Pure,
    run: sql_prettify,
};

#[cfg(test)]
mod tests {

    use crate::testing::*;
    #[test]
    fn sql_prettify_formats() {
        let out = ok(
            "sql-prettify",
            &[("input", "select field1,field2 from my_table where a=1;")],
        );
        assert!(out.starts_with("SELECT"), "{out}");
        assert!(out.contains("FROM"), "{out}");
        let lower = ok(
            "sql-prettify",
            &[("input", "SELECT a FROM b"), ("keywordCase", "lower")],
        );
        assert!(lower.starts_with("select"), "{lower}");
        assert!(run("sql-prettify", &[("input", "")]).is_err());
        assert!(run("sql-prettify", &[("input", "select 1"), ("indent", "x")]).is_err());
    }

    // ── case-converter ──────────────────────────────────────────────────

    #[test]
    fn between_stays_on_one_line() {
        let out = ok(
            "sql-prettify",
            &[(
                "input",
                "select 1 from t where a between 1 and 2 and b='between\n and' and c not between (select 1) and 3",
            )],
        );
        assert!(
            out.contains("a BETWEEN 1 AND 2\n  AND b = 'between\n and'\n  AND c"),
            "{out}"
        );
        assert_eq!(
            super::join_between("x BETWEEN 1\n  AND 2\n  AND y"),
            "x BETWEEN 1 AND 2\n  AND y"
        );
    }
}

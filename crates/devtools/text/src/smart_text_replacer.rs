//! `smart-text-replacer` — it-tools PRs #1290 / #976.
//!
//! Find and replace with a regex, plus the line-break handling that is the
//! other half of the upstream tool: a file that came from the wrong platform.

use crate::*;
use anyhow::{Context, Result, bail};

/// Normalise to one line-ending flavour. `Keep` leaves mixed endings mixed,
/// which is what you want while you are still hunting for the odd one out.
fn line_breaks(text: &str, style: &str) -> Result<String> {
    // Fold to LF first, so a CRLF file does not become CRCRLF.
    let lf = text.replace("\r\n", "\n").replace('\r', "\n");
    Ok(match style {
        "Keep" => text.to_string(),
        "LF (Unix)" => lf,
        "CRLF (Windows)" => lf.replace('\n', "\r\n"),
        "CR (classic Mac)" => lf.replace('\n', "\r"),
        "Join lines" => lf.replace('\n', " "),
        "Strip blank lines" => lf
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        other => bail!("unknown line break handling: {other}"),
    })
}

/// `$1`, `${1}`, `$name`, `$&` and `$$` as an editor reads them. The crate's own
/// expansion takes the longest name it can, so `$1_new` asks for a group called
/// `1_new` and silently inserts nothing.
fn expand(template: &str, caps: &fancy_regex::Captures<str>) -> String {
    static REF: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = REF.get_or_init(|| {
        regex::Regex::new(r"\$(?:(\$)|(&)|(\d{1,2})|\{(\w+)\}|([A-Za-z_]\w*))")
            .expect("static regex")
    });
    re.replace_all(template, |r: &regex::Captures| {
        if r.get(1).is_some() {
            return "$".to_string();
        }
        let group = |name: &str| match name.parse::<usize>() {
            Ok(i) if i < caps.len() => Some(caps.get(i).map_or("", |m| m.as_str())),
            Ok(_) => None,
            Err(_) => caps.name(name).map(|m| m.as_str()),
        };
        let name = r
            .get(3)
            .or_else(|| r.get(4))
            .or_else(|| r.get(5))
            .map_or("0", |m| m.as_str());
        // A reference to nothing stays as typed: a price is `$5` too.
        group(name).unwrap_or(&r[0]).to_string()
    })
    .into_owned()
}

fn replace(a: &Args) -> Result<String> {
    let input = s(a, "input", "");
    if input.is_empty() {
        bail!("paste the text to work on");
    }
    let find = s(a, "find", "");
    let with = s(a, "replace", "");
    let mut replacements = 0usize;

    let replaced = if find.is_empty() {
        input.to_string()
    } else if b(a, "regex", false) {
        let pattern = if b(a, "caseSensitive", true) {
            find.to_string()
        } else {
            format!("(?i){find}")
        };
        let re =
            fancy_regex::Regex::new(&pattern).context("that is not a valid regular expression")?;
        re.try_replacen(input, 0, |caps: &fancy_regex::Captures<str>| {
            replacements += 1;
            expand(with, caps)
        })
        .context("the search was given up")?
        .into_owned()
    } else if b(a, "caseSensitive", true) {
        replacements = input.matches(find).count();
        input.replace(find, with)
    } else {
        // Not by lowering both sides: `İ` grows when lowered, and every position
        // behind it would then point at the wrong place in the original.
        let re = regex::RegexBuilder::new(&regex::escape(find))
            .case_insensitive(true)
            .build()
            .context("that search text is too long")?;
        re.replace_all(input, |_: &regex::Captures| {
            replacements += 1;
            with.to_string()
        })
        .into_owned()
    };

    let text = line_breaks(&replaced, s(a, "lineBreaks", "Keep"))?;
    Ok([
        section("Result", Ok(text.clone())),
        section(
            "Changed",
            Ok(format!(
                "{replacements} replacement(s)\n{} line(s), {} character(s)\n",
                text.lines().count(),
                text.chars().count()
            )),
        ),
    ]
    .join("\n\n"))
}

pub static TOOL: Tool = Tool {
    id: "smart-text-replacer",
    name: "Smart text replacer",
    description: "Find and replace with or without a regex, and fix the line endings while you are there.",
    category: Category::Text,
    keywords: &[
        "replace",
        "find",
        "regex",
        "substitute",
        "crlf",
        "line",
        "endings",
        "sed",
    ],
    fields: &[
        Field::area("input", "Text"),
        Field::text("find", "Find"),
        Field::text("replace", "Replace with"),
        Field::bool("regex", "Treat as a regular expression", "false"),
        Field::bool("caseSensitive", "Case sensitive", "true"),
        Field::select(
            "lineBreaks",
            "Line breaks",
            &[
                "Keep",
                "LF (Unix)",
                "CRLF (Windows)",
                "CR (classic Mac)",
                "Join lines",
                "Strip blank lines",
            ],
            "Keep",
        ),
    ],
    kind: Kind::Pure,
    run: replace,
};

#[cfg(test)]
mod tests {
    use crate::testing::*;

    #[test]
    fn plain_regex_and_case_folding() {
        let out = ok(
            "smart-text-replacer",
            &[
                ("input", "Cat cat CAT"),
                ("find", "cat"),
                ("replace", "dog"),
            ],
        );
        assert!(out.contains("Cat dog CAT"), "{out}");
        assert!(out.contains("1 replacement(s)"), "{out}");
        // Case-insensitive replaces all three but keeps the rest as typed.
        let ci = ok(
            "smart-text-replacer",
            &[
                ("input", "Cat cat CAT!"),
                ("find", "cat"),
                ("replace", "dog"),
                ("caseSensitive", "false"),
            ],
        );
        assert!(ci.contains("dog dog dog!"), "{ci}");
        assert!(ci.contains("3 replacement(s)"), "{ci}");
        // A regex with a capture group.
        let re = ok(
            "smart-text-replacer",
            &[
                ("input", "id=17 id=23"),
                ("find", r"id=(\d+)"),
                ("replace", "#$1"),
                ("regex", "true"),
            ],
        );
        assert!(re.contains("#17 #23"), "{re}");
        assert!(
            run(
                "smart-text-replacer",
                &[("input", "x"), ("find", "("), ("regex", "true")]
            )
            .is_err()
        );
    }

    #[test]
    fn line_endings_are_normalised_not_doubled() {
        let crlf = ok(
            "smart-text-replacer",
            &[("input", "a\r\nb\nc"), ("lineBreaks", "CRLF (Windows)")],
        );
        assert!(crlf.contains("a\r\nb\r\nc"), "{crlf:?}");
        assert!(
            !crlf.contains("\r\r"),
            "no doubled carriage returns: {crlf:?}"
        );
        let lf = ok(
            "smart-text-replacer",
            &[("input", "a\r\nb"), ("lineBreaks", "LF (Unix)")],
        );
        assert!(lf.contains("a\nb") && !lf.contains('\r'), "{lf:?}");
        let joined = ok(
            "smart-text-replacer",
            &[("input", "a\nb\nc"), ("lineBreaks", "Join lines")],
        );
        assert!(joined.contains("a b c"), "{joined}");
        let stripped = ok(
            "smart-text-replacer",
            &[("input", "a\n\n\nb"), ("lineBreaks", "Strip blank lines")],
        );
        assert!(stripped.contains("a\nb"), "{stripped:?}");
        assert!(run("smart-text-replacer", &[]).is_err());
    }

    #[test]
    fn references_end_where_the_number_ends() {
        let out = |find, with| {
            ok(
                "smart-text-replacer",
                &[
                    ("input", "ab"),
                    ("find", find),
                    ("replace", with),
                    ("regex", "true"),
                ],
            )
        };
        assert!(out("(a)(b)", "$2_$1x$$ $9 $&").starts_with("Result:\nb_ax$ $9 ab\n"));
        assert!(out("(?<n>a)b", "${n}$n").starts_with("Result:\naa\n"));
        assert!(out("(?<=a)b", "-").starts_with("Result:\na-\n"));
    }

    #[test]
    fn ignoring_case_survives_letters_that_grow() {
        let out = ok(
            "smart-text-replacer",
            &[
                ("input", "İx X"),
                ("find", "x"),
                ("replace", "$1"),
                ("caseSensitive", "false"),
            ],
        );
        assert!(out.starts_with("Result:\nİ$1 $1\n"), "{out}");
    }
}

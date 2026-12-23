//! `stacktrace-formatter` — it-tools PR #1307.
//!
//! A stack trace almost never arrives as a stack trace. It arrives as one line
//! of a JSON log with `\n` spelled out, or wrapped by a terminal, and the job
//! is to get it back to something readable.

use crate::*;
use anyhow::{Result, bail};
use std::fmt::Write as _;

/// Undo the escaping a log pipeline added: the two-character spellings of
/// newline, tab, quote and backslash, plus `\uXXXX`.
pub(crate) fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('u') => {
                let hex: String = chars.clone().take(4).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) => {
                        for _ in 0..4 {
                            chars.next();
                        }
                        out.push(ch);
                    }
                    None => out.push_str("\\u"),
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Is this line a frame rather than a message? Java/Kotlin `at x.y(F.java:1)`,
/// JS `at fn (file:1:2)`, Rust `  12: core::…`, Python `  File "x", line 1`,
/// Go `\tmain.go:17 +0x1d`.
pub(crate) fn is_frame(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("at ")
        || t.starts_with("File \"")
        || t.starts_with("from ")
        || t.starts_with("#")
        || t.split_once(':')
            .is_some_and(|(n, _)| !n.is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()))
}

/// A new exception starts here: `Caused by:`, `Suppressed:`, Python's chaining
/// sentences. The first `Traceback` is the trace itself and no cause.
fn is_cause(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("Caused by")
        || t.starts_with("Suppressed")
        || t.starts_with("The above exception")
        || t.starts_with("During handling")
}

/// Java's `... 12 more`: frames shared with the exception above.
fn is_elision(line: &str) -> bool {
    line.trim_start()
        .strip_prefix("... ")
        .is_some_and(|r| r.ends_with(" more"))
}

/// Break a trace that lost its newlines in front of every frame and every cause.
///
/// A frame is `at` with a place behind it, in brackets or as `file:1:2`. The word
/// alone is not enough: "unexpected token at position 3" is a message.
fn unwrap_line(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"\s+(at (?:async |new )?[^\s()]+(?: \[as [^\]]+\])? ?\([^()]*\)",
            r"|at (?:async )?\S+:\d+:\d+",
            r"|Caused by: |Suppressed: |\.\.\. \d+ (?:more|common frames omitted))",
        ))
        .expect("static regex")
    });
    re.replace_all(text.trim(), "\n$1").into_owned()
}

fn stacktrace(a: &Args) -> Result<String> {
    let raw = s(a, "input", "");
    if raw.trim().is_empty() {
        bail!("paste a stack trace — escaped, wrapped or straight from the log");
    }
    let text = unescape(raw);
    let text = if text.trim().lines().count() == 1 {
        unwrap_line(&text)
    } else {
        text
    };
    // In Python the indentation says what is code and what is a message.
    let python = text.contains("Traceback (");

    let (mut frames, mut causes) = (0usize, 0usize);
    let mut out = String::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        frames += usize::from(is_frame(line));
        causes += usize::from(is_cause(line));
        if python {
            let _ = writeln!(out, "{line}");
        } else if is_cause(line) {
            let _ = writeln!(out, "\n{}", line.trim());
        } else if is_frame(line) || is_elision(line) {
            let _ = writeln!(out, "    {}", line.trim());
        } else {
            let _ = writeln!(out, "{}", line.trim());
        }
    }
    Ok([
        section("Formatted", Ok(out)),
        section(
            "Shape",
            Ok(format!("{frames} frame(s), {causes} chained cause(s)\n")),
        ),
    ]
    .join("\n\n"))
}

pub static TOOL: Tool = Tool {
    id: "stacktrace-formatter",
    name: "Stack trace formatter",
    description: "Unescape and re-indent a stack trace that arrived as one line of JSON log.",
    category: Category::Development,
    keywords: &[
        "stacktrace",
        "exception",
        "log",
        "unescape",
        "java",
        "format",
        "trace",
    ],
    fields: &[Field::area("input", "Stack trace")],
    kind: Kind::Pure,
    run: stacktrace,
};

#[cfg(test)]
mod tests {
    use crate::testing::*;

    #[test]
    fn a_json_log_line_becomes_a_trace_again() {
        let logged = r#"java.lang.IllegalStateException: boom\n\tat com.foo.Bar.run(Bar.java:42)\n\tat com.foo.Bar.main(Bar.java:11)\nCaused by: java.io.IOException: disk\n\tat java.base/java.io.File.read(File.java:9)"#;
        let out = ok("stacktrace-formatter", &[("input", logged)]);
        assert!(
            out.contains("java.lang.IllegalStateException: boom"),
            "{out}"
        );
        assert!(out.contains("    at com.foo.Bar.run(Bar.java:42)"), "{out}");
        assert!(
            out.contains("Caused by: java.io.IOException: disk"),
            "{out}"
        );
        assert!(out.contains("3 frame(s), 1 chained cause(s)"), "{out}");
        // `\n` really became a newline rather than staying two characters.
        assert!(!out.contains("\\n"), "{out}");
    }

    #[test]
    fn other_runtimes_and_the_one_line_case() {
        // Python, with its own frame syntax and chaining sentence.
        let py = "Traceback (most recent call last):\n  File \"a.py\", line 3, in <module>\n    main()\nValueError: nope";
        let out = ok("stacktrace-formatter", &[("input", py)]);
        assert!(
            out.contains("\n  File \"a.py\", line 3, in <module>\n    main()"),
            "{out}"
        );
        assert!(out.contains("ValueError: nope"), "{out}");
        // A trace flattened onto one line by a console still splits.
        let flat = "Error: x at a (f.js:1:2) at b (f.js:3:4) at c (f.js:5:6)";
        let js = ok("stacktrace-formatter", &[("input", flat)]);
        assert!(js.contains("3 frame(s)"), "{js}");
        assert!(js.contains("    at b (f.js:3:4)"), "{js}");
        // The two characters backslash-t are a tab in disguise.
        assert!(ok("stacktrace-formatter", &[("input", "a\\tb")]).contains("a\tb"));
        assert!(run("stacktrace-formatter", &[]).is_err());
    }

    #[test]
    fn one_line_is_broken_at_frames_and_causes_only() {
        let out = ok(
            "stacktrace-formatter",
            &[(
                "input",
                "a.E: token at position 3 at a.B.c(B.java:1) Caused by: b.F: y at g.H.i(H.java:3) ... 2 more",
            )],
        );
        assert!(
            out.contains(
                "a.E: token at position 3\n    at a.B.c(B.java:1)\n\nCaused by: b.F: y\n    at g.H.i(H.java:3)\n    ... 2 more\n"
            ),
            "{out}"
        );
        assert!(out.contains("2 frame(s), 1 chained cause(s)"), "{out}");
    }

    #[test]
    fn python_keeps_its_indentation() {
        let trace = "Traceback (most recent call last):\n  File \"a.py\", line 1, in <module>\n    f()\nValueError: x\n";
        let out = ok("stacktrace-formatter", &[("input", trace)]);
        assert!(out.contains(trace), "{out}");
        assert!(out.contains("1 frame(s), 0 chained"), "{out}");
    }
}

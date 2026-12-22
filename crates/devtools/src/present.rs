//! What a tool's output *is*, for whoever has to show it.
//!
//! A tool returns one string. That keeps a tool one function and lets the MCP
//! server hand the same text to an agent, but a window can do better than a text
//! box with twelve digests in it. Everything here reads the string back — or says
//! something about the tool that its `fields` do not — and none of it needs a
//! window, so all of it is tested here.
use rp_devtools_common::split_sections;

/// One line of a result that is a table of values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueRow<'a> {
    /// The label over the values that follow.
    Heading(&'a str),
    Value {
        label: &'a str,
        value: &'a str,
    },
    /// A line that is neither: shown, but there is nothing in it to copy.
    Note(&'a str),
}

/// The tools whose output is `label: value` lines.
///
/// A list and not a guess from the text: YAML, HTTP headers and a stylesheet are
/// `label: value` lines too, and cutting a document into a table would be wrong.
const TABLES: &[&str] = &[
    "bip39-generator",
    "case-converter",
    "color-converter",
    "crc-calculator",
    "data-storage-unit-converter",
    "date-duration-calculator",
    "date-time-converter",
    "eta-calculator",
    "floating-point-converter",
    "hash-text",
    "hdd-size-calculator",
    "hex-base64-converter",
    "iban-validator-and-parser",
    "integer-base-converter",
    "integers-to-ip",
    "ipv4-address-converter",
    "ipv4-subnet-calculator",
    "ipv6-address-converter",
    "ipv6-subnet-calculator",
    "ipv6-ula-generator",
    "mac-address-converter",
    "mac-address-lookup",
    "objectid-generator-and-parser",
    "password-strength-analyser",
    "phone-parser-and-formatter",
    "raid-calculator",
    "sla-computer",
    "snowflake-id-parser",
    "temperature-converter",
    "text-statistics",
    "ttl-calculator",
    "url-parser",
    "user-agent-parser",
    "week-numbers-converter",
];

/// A value longer than this is a document, whatever line it stands on.
const LONGEST_VALUE: usize = 2_000;

/// The output as a table, or `None` when it is better shown as text.
pub fn value_rows<'a>(tool: &str, output: &'a str) -> Option<Vec<ValueRow<'a>>> {
    if TABLES.contains(&tool) {
        let rows: Vec<_> = output
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(value_row)
            .collect();
        let rows = lone_lines(rows);
        return rows
            .iter()
            .any(|r| matches!(r, ValueRow::Value { .. }))
            .then_some(rows);
    }
    // Any other tool with labelled panels, as long as every panel is one line.
    let parts = split_sections(output);
    if parts.iter().any(|(label, _)| label.is_empty()) {
        return None;
    }
    parts
        .into_iter()
        .map(|(label, value)| {
            let value = value.trim();
            (!value.contains('\n') && value.len() <= LONGEST_VALUE)
                .then_some(ValueRow::Value { label, value })
        })
        .collect()
}

/// A heading with a single line under it is a label and its value, broken over two
/// lines: `Generated ObjectId:` and the id. As a value it can be copied.
fn lone_lines(rows: Vec<ValueRow<'_>>) -> Vec<ValueRow<'_>> {
    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        let ends = matches!(rows.get(i + 2), None | Some(ValueRow::Heading(_)));
        match (rows[i], rows.get(i + 1)) {
            (ValueRow::Heading(label), Some(ValueRow::Note(value))) if ends => {
                out.push(ValueRow::Value {
                    label,
                    value: value.trim(),
                });
                i += 2;
            }
            (row, _) => {
                out.push(row);
                i += 1;
            }
        }
    }
    out
}

fn value_row(line: &str) -> ValueRow<'_> {
    // Only the front: `Password: ` with nothing behind it is a value that is
    // empty, and `Range:` is a heading. The space is all that tells them apart.
    let line = line.trim_start();
    match line.split_once(": ") {
        Some((label, value)) => ValueRow::Value {
            label: label.trim(),
            value: value.trim(),
        },
        None => match line.trim_end().strip_suffix(':') {
            Some(label) => ValueRow::Heading(label),
            None => ValueRow::Note(line.trim_end()),
        },
    }
}

/// Tools that draw at random, so running one again on the same input is a request
/// for another result. `random_tools_are_the_ones_listed` holds this to the truth.
const RANDOM: &[&str] = &[
    "bcrypt",
    "bip39-generator",
    "dice-roller",
    "encryption",
    "fake-data-generator",
    "htpasswd-generator",
    "ipv6-ula-generator",
    "lorem-ipsum-generator",
    "mac-address-generator",
    "nanoid-generator",
    "objectid-generator-and-parser",
    "passphrase-generator",
    "pin-code-generator",
    "random-port-generator",
    "rsa-encryption",
    "rsa-key-pair-generator",
    "token-generator",
    "ulid-generator",
    "uuid-generator",
];

pub fn is_random(tool: &str) -> bool {
    RANDOM.contains(&tool)
}

/// Tools that take longer than a frame however short their input is.
pub fn is_slow(tool: &str) -> bool {
    matches!(
        tool,
        "bcrypt" | "htpasswd-generator" | "rsa-encryption" | "rsa-key-pair-generator"
    )
}

/// The first `<svg>…</svg>` in a result.
pub fn svg_in(output: &str) -> Option<&str> {
    let start = output.find("<svg")?;
    let end = output[start..].find("</svg>")? + start + "</svg>".len();
    Some(&output[start..end])
}

/// The extension to suggest when a result is saved. Only what can be told for
/// certain; everything else is text.
pub fn output_extension(output: &str) -> &'static str {
    let text = output.trim();
    if text.starts_with(['{', '[']) && serde_json::from_str::<serde_json::Value>(text).is_ok() {
        "json"
    } else if text.starts_with("<?xml") {
        "xml"
    } else {
        "txt"
    }
}

const JSON: &str = r#"{"id": 7, "name": "Ada", "tags": ["admin", "ops"], "address": {"city": "Berlin", "zip": "10115"}}"#;
const JSON_ROWS: &str = r#"[{"id": 1, "name": "Ada"}, {"id": 2, "name": "Linus"}]"#;
const YAML: &str = "service: web\nreplicas: 3\nports:\n  - 80\n  - 443\nenv:\n  LOG_LEVEL: info\n";
const TOML: &str = "title = \"web\"\nreplicas = 3\n\n[env]\nLOG_LEVEL = \"info\"\n";
const XML: &str = "<order id=\"7\"><item sku=\"A1\">Tea</item><item sku=\"B2\">Mug</item></order>";
const MARKDOWN: &str =
    "# Guide\n\n## Install\n\nRun `make`.\n\n## Use\n\n- open a file\n- press **Send**\n";
const CSV: &str = "Name,Role,City\nAda,Engineer,London\nLinus,Maintainer,Portland\n";
const LOG: &str = "user=ada@example.com ip=10.0.0.7 card=4111 1111 1111 1111\nAuthorization: Bearer abcdef0123456789\n";
const PROSE: &str = "The quick brown fox jumps over the lazy dog. It does so every day.";

/// An example for a document field that opens empty, so a tool can be tried
/// before there is anything to paste. `every_sample_produces_a_result` runs each.
pub fn sample(tool: &str, field: &str) -> Option<&'static str> {
    Some(match (tool, field) {
        ("json-viewer" | "json-minify" | "json-size-analyzer", _)
        | ("json-to-schema" | "json-to-toml" | "json-to-xml" | "json-to-yaml-converter", _) => JSON,
        ("json-to-csv", _) => JSON_ROWS,
        ("json-diff", "left") => r#"{"name": "Ada", "role": "dev"}"#,
        ("json-diff", _) => r#"{"name": "Ada", "role": "lead", "since": 2024}"#,
        ("yaml-viewer" | "yaml-to-json-converter" | "yaml-to-toml", _) => YAML,
        ("toml-to-json" | "toml-to-yaml", _) => TOML,
        ("xml-formatter" | "xml-to-json", _) => XML,
        ("markdown-to-html" | "markdown-toc-generator", _) => MARKDOWN,
        ("markdown-table-generator", _) => CSV,
        ("sql-prettify", _) => {
            "select u.id, u.name, count(o.id) from users u left join orders o on o.user_id = u.id where u.active = true group by u.id, u.name order by 3 desc"
        }
        ("sensitive-data-masker", _) => LOG,
        ("case-converter" | "text-to-binary" | "text-to-unicode", "input" | "text") => {
            "Hello world"
        }
        (
            "text-to-nato-alphabet" | "crc-calculator" | "gzip-string-converter",
            "input" | "text",
        ) => "Hello world",
        ("ascii-text-drawer", _) => "Hello",
        ("text-statistics" | "ai-prompt-splitter" | "slugify-string", _) => PROSE,
        ("text-diff", "old") => "one\ntwo\nthree\n",
        ("text-diff", _) => "one\n2\nthree\nfour\n",
        ("base64-string-converter", "input") => "Hello world",
        ("base64-string-converter", "base64") => "SGVsbG8gd29ybGQ=",
        ("qr-code-generator", _) => "https://example.com",
        ("luhn-checker", _) => "4111 1111 1111 1111\n4111 1111 1111 1112",
        ("email-normalizer", _) => "Ada.Lovelace+news@gmail.com\nLINUS@Example.com",
        ("jwt-parser", _) => {
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiYWRtaW4iOnRydWV9.MzXXc7P0HPPzPLlXY21kGLBKTdYzq3bdhz76hn8fBYk"
        }
        ("user-agent-parser", _) => {
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36"
        }
        ("stacktrace-formatter", _) => {
            "java.lang.IllegalStateException: no session\\n\\tat com.example.Auth.check(Auth.java:42)\\n\\tat com.example.Main.main(Main.java:7)"
        }
        ("list-converter", _) => "pear\napple\nplum\napple",
        ("list-comparison", "listA") => "apple\npear\nplum",
        ("list-comparison", _) => "pear\nfig",
        ("benchmark-builder", _) => "Old parser: 12, 14, 13\nNew parser: 7, 8, 7",
        ("smart-text-replacer", _) => PROSE,
        ("string-obfuscator", _) => "sk_live_0123456789abcdef",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Args, FieldKind, Kind, all, find};

    fn defaults(tool: &crate::Tool) -> Args {
        tool.fields
            .iter()
            .map(|f| (f.key.to_string(), f.default.to_string()))
            .collect()
    }

    #[test]
    fn every_listed_id_is_a_tool() {
        for id in TABLES.iter().chain(RANDOM) {
            assert!(find(id).is_some(), "{id} is not in the registry");
        }
    }

    /// A tool that fails on what it opens with must be waiting for the user, not
    /// broken: there has to be a text field that is still blank. The nano id tool
    /// rejected its own empty alphabet for as long as nobody looked.
    #[test]
    fn a_tool_only_fails_on_its_defaults_when_something_is_missing() {
        for tool in all().iter().filter(|t| t.kind == Kind::Pure) {
            if (tool.run)(&defaults(tool)).is_err() {
                assert!(
                    tool.fields.iter().any(|f| f.default.is_empty()
                        && matches!(f.kind, FieldKind::Text | FieldKind::TextArea)),
                    "{} fails on its own defaults",
                    tool.id
                );
            }
        }
        for id in ["nanoid-generator", "uuid-generator", "token-generator"] {
            let tool = find(id).unwrap();
            assert!((tool.run)(&defaults(tool)).is_ok(), "{id}");
        }
    }

    /// Every example is one its tool can use, and there is one for every document
    /// tool that opens empty enough to need it.
    #[test]
    fn every_sample_produces_a_result() {
        for tool in all().iter().filter(|t| t.kind == Kind::Pure) {
            let mut args = defaults(tool);
            let mut any = false;
            for f in tool.fields {
                if let Some(text) = sample(tool.id, f.key).filter(|_| f.kind == FieldKind::TextArea)
                {
                    args.insert(f.key.to_string(), text.to_string());
                    any = true;
                }
            }
            if any {
                let out = (tool.run)(&args)
                    .unwrap_or_else(|e| panic!("{}: the example fails: {e:#}", tool.id));
                assert!(!out.trim().is_empty(), "{}: nothing came out", tool.id);
            }
        }
    }

    /// Run everything twice. What differs is random, and the list has to say so —
    /// it is what puts "Generate again" on the pane.
    #[test]
    fn random_tools_are_the_ones_listed() {
        // Not the clock's fault: these print "now".
        const CLOCK: &[&str] = &["date-time-converter", "eta-calculator"];
        for tool in all()
            .iter()
            .filter(|t| t.kind == Kind::Pure && !is_slow(t.id))
        {
            let args = defaults(tool);
            let runs: Vec<_> = (0..8).map(|_| (tool.run)(&args).ok()).collect();
            let differs = runs.windows(2).any(|w| w[0] != w[1]);
            if differs && !CLOCK.contains(&tool.id) {
                assert!(is_random(tool.id), "{} is random and not listed", tool.id);
            }
        }
    }

    #[test]
    fn a_digest_table_has_one_row_per_digest() {
        let tool = find("hash-text").unwrap();
        let out = (tool.run)(&defaults(tool)).unwrap();
        let rows = value_rows("hash-text", &out).unwrap();
        assert!(rows.contains(&ValueRow::Value {
            label: "MD5",
            value: "d41d8cd98f00b204e9800998ecf8427e",
        }));
        assert_eq!(rows.len(), out.lines().count());
    }

    #[test]
    fn a_heading_over_one_line_is_a_value() {
        assert_eq!(
            value_rows("ttl-calculator", "Id:\nabc\n\nMore:\na: 1\nfree text\n"),
            Some(vec![
                ValueRow::Value {
                    label: "Id",
                    value: "abc"
                },
                ValueRow::Heading("More"),
                ValueRow::Value {
                    label: "a",
                    value: "1"
                },
                ValueRow::Note("free text"),
            ])
        );
    }

    #[test]
    fn a_document_is_never_cut_into_a_table() {
        assert_eq!(value_rows("yaml-viewer", "a: 1\nb: 2\n"), None);
        assert_eq!(value_rows("x", "Token:\nabc\n\nHeader:\n{\n}\n"), None);
        assert_eq!(value_rows("x", "just text"), None);
    }

    #[test]
    fn one_line_panels_are_a_table_for_any_tool() {
        assert_eq!(
            value_rows("x", "Encoded:\na%20b\n\nDecoded:\na b\n"),
            Some(vec![
                ValueRow::Value {
                    label: "Encoded",
                    value: "a%20b"
                },
                ValueRow::Value {
                    label: "Decoded",
                    value: "a b"
                },
            ])
        );
    }

    #[test]
    fn a_picture_is_cut_out_of_the_text_around_it() {
        assert_eq!(
            svg_in("SVG:\n<svg a=\"1\"><g/></svg>\nmore"),
            Some("<svg a=\"1\"><g/></svg>")
        );
        assert_eq!(svg_in("<svg never closed"), None);
    }

    #[test]
    fn a_saved_result_gets_an_extension_it_deserves() {
        assert_eq!(output_extension(" {\"a\": 1}\n"), "json");
        assert_eq!(output_extension("[section]\nkey = 1"), "txt");
        assert_eq!(output_extension("<?xml version=\"1.0\"?><a/>"), "xml");
    }
}

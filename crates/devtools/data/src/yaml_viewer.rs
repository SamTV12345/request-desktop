//! `yaml-viewer`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool, arg};
use anyhow::{Result, bail};

/// Scalars whose spelling matters and would not survive the parser.
///
/// it-tools PR #1434 was about integers wider than 64 bits, which came back
/// rounded. The same goes for `version: 1.10` (printed as `1.1`), for
/// `defaultMode: 0644` (printed as the string `'0644'`) and, the other way round,
/// for `answer: 'no'`, which without its quotes is false to a YAML 1.1 reader. A
/// formatter must not edit what it is formatting.
///
/// So everything that starts like a number, and every quoted word that would mean
/// something else bare, travels as a placeholder and is put back letter for
/// letter. The characters around it are captured rather than looked at, because
/// the `regex` crate has no lookaround.
fn kept_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        let word = "(?i:y|n|yes|no|on|off)|[0-9][0-9_.:+-]*";
        regex::Regex::new(&format!(
            r#"(?m)(^|[\s,\[\{{])([+-]?[0-9](?:[0-9A-Za-z_.:+-]*[0-9A-Za-z_.])?|'(?:{word})'|"(?:{word})")($|[\s,\]\}}])"#
        ))
        .expect("static regex")
    })
}

fn shielded(raw: &str) -> (String, Shield) {
    let mut shield = Shield::new(raw);
    let mut text = raw.to_string();
    // Twice: a match takes the comma behind it, so in `[1,2]` the second number
    // has nothing left in front of it the first time.
    for _ in 0..2 {
        text = kept_re()
            .replace_all(&text, |c: &regex::Captures| {
                format!("{}{}{}", &c[1], shield.hide(c[2].to_string()), &c[3])
            })
            .into_owned();
    }
    (text, shield)
}

fn sorted_yaml(v: serde_norway::Value) -> serde_norway::Value {
    use serde_norway::Value;
    match v {
        Value::Mapping(m) => {
            let mut members: Vec<_> = m.into_iter().map(|(k, v)| (k, sorted_yaml(v))).collect();
            members.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            Value::Mapping(members.into_iter().collect())
        }
        Value::Sequence(a) => Value::Sequence(a.into_iter().map(sorted_yaml).collect()),
        other => other,
    }
}

pub(crate) fn yaml_viewer(args: &Args) -> Result<String> {
    let t = &TOOLS[13];
    let raw = arg(args, t, "input").trim();
    if raw.is_empty() {
        bail!("no YAML input");
    }
    let (text, shield) = shielded(raw);
    // Where a placeholder cannot stand (`!!int 3`), and for an error that points
    // at the user's own line and column, the text as it was typed decides.
    let (docs, shield) = match yaml_docs(&text) {
        Ok(docs) => (docs, shield),
        Err(_) => (yaml_docs(raw)?, Shield::new(raw)),
    };
    let sort = flag(args, t, "sortKeys");
    let mut out = Vec::with_capacity(docs.len());
    for doc in docs {
        let doc = if sort { sorted_yaml(doc) } else { doc };
        out.push(serde_norway::to_string(&doc)?);
    }
    Ok(shield.restore(&out.join("---\n")))
}

pub static TOOL: Tool = Tool {
    id: "yaml-viewer",
    name: "YAML prettify and validate",
    description: "Format and validate YAML, several documents included. Comments are not kept.",
    category: Category::Data,
    keywords: &["yaml", "yml", "viewer", "prettify", "validate"],
    fields: &[
        Field::area("input", "YAML"),
        Field::bool("sortKeys", "Sort keys", "false"),
    ],
    kind: Kind::Pure,
    run: yaml_viewer,
};

#[cfg(test)]
mod tests {

    use crate::testing::*;
    #[test]
    fn yaml_viewer_normalises() {
        let out = ok("yaml-viewer", &[("input", "b:   2\na: 1")]);
        assert!(out.starts_with("b: 2"), "{out}");
        let sorted = ok(
            "yaml-viewer",
            &[("input", "b:   2\na: 1"), ("sortKeys", "true")],
        );
        assert!(sorted.starts_with("a: 1"), "{sorted}");
    }

    /// PR #1434: digits in, the same digits out.
    #[test]
    fn yaml_viewer_keeps_big_integers_exact() {
        for n in [
            "18446744073709551615",           // u64::MAX, already fine
            "123456789012345678901234567890", // used to be a hard error
            "1234567890123456789012345678901234567890123456789012345678901234567890", // used to go exponential
            "-123456789012345678901234567890",
        ] {
            let out = ok("yaml-viewer", &[("input", &format!("a: {n}"))]);
            assert_eq!(out.trim(), format!("a: {n}"), "{n}");
        }
        // In a list and in a flow sequence too.
        let big = "123456789012345678901234567890";
        let out = ok(
            "yaml-viewer",
            &[("input", &format!("a:\n  - {big}\nb: [{big}, 1]"))],
        );
        assert!(out.contains(big), "{out}");
        assert!(!out.contains('e'), "went exponential: {out}");
        // A quoted numeric string keeps its quoting: it is a string, not a
        // number, and shielding it would silently change that.
        let out = ok("yaml-viewer", &[("input", &format!("a: \"{big}\""))]);
        assert!(out.contains(&format!("\"{big}\"")), "{out}");
    }

    #[test]
    fn a_formatter_leaves_the_values_alone() {
        for doc in [
            "version: 1.10",
            "defaultMode: 0644",
            "answer: 'no'",
            "answer: no",
            "port: \"22:22\"",
            "ports: 22:22",
            "day: 2024-01-01",
            "day: '2024-01-01'",
            "n: 1_000",
            "image: !Ref Name",
            "a: 1\n---\nb: 2",
            "1: one",
        ] {
            assert_eq!(ok("yaml-viewer", &[("input", doc)]).trim(), doc);
        }
        assert_eq!(
            ok("yaml-viewer", &[("input", "a: [1.10,2.20,'no']")]),
            "a:\n- 1.10\n- 2.20\n- 'no'\n"
        );
        assert_eq!(ok("yaml-viewer", &[("input", "a: !!int 3")]), "a: 3\n");
    }

    #[test]
    fn yaml_becomes_json_the_way_it_is_used() {
        let json = |yaml| ok("yaml-to-json-converter", &[("input", yaml)]);
        let same = |yaml, want: &str| {
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&json(yaml)).unwrap(),
                serde_json::from_str::<serde_json::Value>(want).unwrap(),
                "{yaml}"
            );
        };
        same("a: 1\n---\nb: 2\n---\n", r#"[{"a":1},{"b":2}]"#);
        same("80: http\ntrue: x", r#"{"80":"http","true":"x"}"#);
        same(
            "base: &b {x: 1}\nc:\n  <<: *b\n  y: 2",
            r#"{"base":{"x":1},"c":{"x":1,"y":2}}"#,
        );
        same("a: !Ref b", r#"{"a":"b"}"#);
    }

    #[test]
    fn text_that_yaml_11_would_misread_is_quoted() {
        assert_eq!(
            ok(
                "json-to-yaml-converter",
                &[(
                    "input",
                    r#"{"on":"no","d":"2024-01-01","p":"22:22","t":"yes sir","b":false}"#
                )]
            ),
            "'on': 'no'\nd: '2024-01-01'\np: '22:22'\nt: yes sir\nb: false\n"
        );
    }

    #[test]
    fn toml_dates_and_nulls() {
        assert_eq!(
            ok(
                "toml-to-json",
                &[("input", "d = 2024-01-01T00:00:00Z\na = 07:30:00")]
            ),
            "{\n  \"d\": \"2024-01-01T00:00:00Z\",\n  \"a\": \"07:30:00\"\n}"
        );
        assert_eq!(
            ok(
                "json-to-toml",
                &[("input", r#"{"a":1,"b":{"c":null,"d":2}}"#)]
            ),
            "a = 1\n\n[b]\nd = 2\n\n# left out, TOML has no null: b.c\n"
        );
        for bad in ["[1]", "1", r#"{"a":[1,null]}"#] {
            assert!(run("json-to-toml", &[("input", bad)]).is_err(), "{bad}");
        }
    }

    /// PR #957: the message must say where.
    #[test]
    fn yaml_viewer_error_names_line_and_column() {
        let e = run("yaml-viewer", &[("input", "a:\n - b\n\tc: 1")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("line") && e.contains("column"), "{e}");
        assert!(run("yaml-viewer", &[("input", "")]).is_err());
    }

    // ── xml ─────────────────────────────────────────────────────────────
}

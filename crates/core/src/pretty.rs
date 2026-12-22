//! JSON re-indenting that keeps every token as it was written.
//!
//! Not `serde_json::to_string_pretty`: that parses numbers, so a 20-digit id comes
//! back rounded, and it rejects a body holding an unquoted `{{variable}}`, which is
//! exactly what a request body in this app looks like.

/// `src` re-indented by two spaces, or why it is not JSON.
pub fn json(src: &str) -> Result<String, String> {
    let tokens = tokens(src);
    // Placeholders stand for a value; check the rest with a real parser.
    let plain: String = tokens
        .iter()
        .map(|t| if t.starts_with("{{") { "null" } else { t })
        .collect::<Vec<_>>()
        .join(" ");
    serde_json::from_str::<serde::de::IgnoredAny>(&plain).map_err(|e| {
        // The position is in the rewritten text and would point nowhere.
        let e = e.to_string();
        e.split(" at line ").next().unwrap_or(&e).to_string()
    })?;

    let mut out = String::with_capacity(src.len() * 2);
    let mut depth = 0usize;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    for (i, t) in tokens.iter().enumerate() {
        match *t {
            "{" | "[" => {
                out.push_str(t);
                if !matches!(tokens.get(i + 1), Some(&"}") | Some(&"]")) {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            "}" | "]" => {
                if !matches!(tokens.get(i.wrapping_sub(1)), Some(&"{") | Some(&"[")) {
                    depth = depth.saturating_sub(1);
                    newline(&mut out, depth);
                }
                out.push_str(t);
            }
            "," => {
                out.push(',');
                newline(&mut out, depth);
            }
            ":" => out.push_str(": "),
            t => out.push_str(t),
        }
    }
    Ok(out)
}

/// Punctuation, strings, `{{placeholders}}` and bare words, without whitespace.
fn tokens(src: &str) -> Vec<&str> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b if b.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
            }
            b'{' => i = placeholder_end(src, i).unwrap_or(i + 1),
            b'}' | b'[' | b']' | b',' | b':' => i += 1,
            _ => {
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !b"\"{}[],:".contains(&bytes[i])
                {
                    i += 1;
                }
            }
        }
        // An escape can step into the middle of a character.
        while !src.is_char_boundary(i) {
            i += 1;
        }
        out.push(&src[start..i]);
    }
    out
}

/// Where the `{{name}}` starting at `at` ends. `{{"a":1}}` is not one: a name has
/// no quotes, braces or line breaks in it.
pub fn placeholder_end(src: &str, at: usize) -> Option<usize> {
    let inner = src[at..].strip_prefix("{{")?;
    let len = inner.find("}}")?;
    let name = &inner[..len];
    (!name.trim().is_empty() && !name.contains(['"', '{', '}', '\n'])).then_some(at + len + 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_matches_serde_on_ordinary_json() {
        for src in [
            r#"{"a":[1,2,{"b":null}],"c":{},"d":[],"e":"x\"y,{}ü"}"#,
            "[]",
            "\"s\"",
            "[[],[{}]]",
        ] {
            let v: serde_json::Value = serde_json::from_str(src).unwrap();
            assert_eq!(
                json(src).unwrap(),
                serde_json::to_string_pretty(&v).unwrap()
            );
        }
    }

    #[test]
    fn numbers_and_placeholders_are_kept_as_written() {
        let out = json(r#"{"id":12345678901234567890123,"f":1.10,"v":{{user.id}},"s":"{{x}}"}"#);
        assert_eq!(
            out.unwrap(),
            "{\n  \"id\": 12345678901234567890123,\n  \"f\": 1.10,\n  \"v\": {{user.id}},\n  \"s\": \"{{x}}\"\n}"
        );
    }

    #[test]
    fn what_is_not_json_is_an_error_not_a_mangled_text() {
        for bad in [
            "",
            "{",
            "{a:1}",
            "<a/>",
            "{\"a\":1,}",
            "\"\\",
            "\"\\ü",
            "1 2",
        ] {
            let e = json(bad).unwrap_err();
            assert!(!e.contains("line"), "{e}");
        }
    }
}

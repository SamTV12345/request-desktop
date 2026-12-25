//! JSON that comes out with the numbers it went in with.
//!
//! `serde_json::Value` holds a number as `i64`, `u64` or `f64`. That is right for
//! computing and wrong for formatting: `12345678901234567890123` came back as
//! `1.2345678901234568e+22` and `1.10` as `1.1`. A tool that promises to change
//! the white space must not change the document, so the ones that do keep every
//! scalar as the text it was.
use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Json {
    /// A number, `true`, `false`, `null` or a string, as JSON text. Strings are
    /// normalised (`\u00e4` is `ä`), which does not change what they say.
    Scalar(String),
    Array(Vec<Json>),
    /// In document order, a repeated key included.
    Object(Vec<(String, Json)>),
}

/// Parse `raw`. `serde_json` is the judge of what JSON is, and of how deep it may
/// nest (128 levels); the scanner below only ever sees what it accepted.
pub(crate) fn parse(raw: &str) -> Result<Json> {
    let raw = raw.trim();
    if raw.is_empty() {
        bail!("no JSON input");
    }
    serde_json::from_str::<serde::de::IgnoredAny>(raw).context("invalid JSON")?;
    let mut scanner = Scanner { raw, at: 0 };
    // `IgnoredAny` skips over depth without counting it.
    scanner.value(0)
}

struct Scanner<'a> {
    raw: &'a str,
    at: usize,
}

impl Scanner<'_> {
    fn peek(&mut self) -> Option<u8> {
        let rest = &self.raw[self.at..];
        self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
        self.raw.as_bytes().get(self.at).copied()
    }

    /// A string token with its quotes.
    fn string(&mut self) -> Result<String> {
        let start = self.at;
        let bytes = self.raw.as_bytes();
        self.at += 1;
        while let Some(b) = bytes.get(self.at) {
            match b {
                b'\\' => self.at += 2,
                b'"' => {
                    self.at += 1;
                    let text: String =
                        serde_json::from_str(&self.raw[start..self.at]).context("invalid JSON")?;
                    return Ok(serde_json::to_string(&text)?);
                }
                _ => self.at += 1,
            }
        }
        bail!("invalid JSON: a string is not closed")
    }

    fn value(&mut self, depth: usize) -> Result<Json> {
        if depth > 128 {
            bail!("invalid JSON: nested deeper than 128 levels");
        }
        match self.peek() {
            Some(b'"') => Ok(Json::Scalar(self.string()?)),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    match self.peek() {
                        Some(b']') => break,
                        Some(b',') => self.at += 1,
                        _ => items.push(self.value(depth + 1)?),
                    }
                }
                self.at += 1;
                Ok(Json::Array(items))
            }
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                loop {
                    match self.peek() {
                        Some(b'}') => break,
                        Some(b',') => self.at += 1,
                        Some(b'"') => {
                            let key = self.string()?;
                            if self.peek() != Some(b':') {
                                bail!("invalid JSON: `:` expected");
                            }
                            self.at += 1;
                            members.push((key, self.value(depth + 1)?));
                        }
                        _ => bail!("invalid JSON: a key expected"),
                    }
                }
                self.at += 1;
                Ok(Json::Object(members))
            }
            Some(_) => {
                let rest = &self.raw[self.at..];
                let end = rest
                    .find([',', ']', '}', ' ', '\t', '\r', '\n'])
                    .unwrap_or(rest.len());
                if end == 0 {
                    bail!("invalid JSON: a value expected");
                }
                self.at += end;
                Ok(Json::Scalar(rest[..end].to_string()))
            }
            None => bail!("invalid JSON: it ends too early"),
        }
    }
}

impl Json {
    /// With every object's keys in order.
    pub(crate) fn sorted(mut self) -> Self {
        match &mut self {
            Json::Array(items) => {
                for item in items {
                    *item = std::mem::replace(item, Json::Array(Vec::new())).sorted();
                }
            }
            Json::Object(members) => {
                for (_, v) in members.iter_mut() {
                    *v = std::mem::replace(v, Json::Array(Vec::new())).sorted();
                }
                members.sort_by_cached_key(|(k, _)| serde_json::from_str::<String>(k).ok());
            }
            Json::Scalar(_) => {}
        }
        self
    }

    /// As text: on one line for an indent of 0, one value a line otherwise.
    pub(crate) fn render(&self, indent: usize) -> String {
        let mut out = String::new();
        self.write(&mut out, indent, 0);
        out
    }

    fn write(&self, out: &mut String, indent: usize, level: usize) {
        let line = |out: &mut String, level: usize| {
            if indent > 0 {
                out.push('\n');
                out.extend(std::iter::repeat_n(' ', indent * level));
            }
        };
        match self {
            Json::Scalar(text) => out.push_str(text),
            Json::Array(items) if items.is_empty() => out.push_str("[]"),
            Json::Object(members) if members.is_empty() => out.push_str("{}"),
            Json::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, level + 1);
                    item.write(out, indent, level + 1);
                }
                line(out, level);
                out.push(']');
            }
            Json::Object(members) => {
                out.push('{');
                for (i, (key, value)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(out, level + 1);
                    out.push_str(key);
                    out.push(':');
                    if indent > 0 {
                        out.push(' ');
                    }
                    value.write(out, indent, level + 1);
                }
                line(out, level);
                out.push('}');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_number_survives() {
        for doc in [
            "12345678901234567890123",
            "1.10",
            "1e5",
            "-0.0",
            r#"{"a":1.0,"b":[1E-7,true,null],"a":2}"#,
            "[]",
            "{}",
            r#""a\"b\\""#,
        ] {
            assert_eq!(parse(doc).unwrap().render(0), doc);
        }
    }

    /// On whatever `serde_json` can hold exactly, the two must print the same.
    #[test]
    fn it_prints_like_serde_json() {
        let doc = r#" { "a" : [ 1 , { } , [ ] , "x,]}" ] , "\u00e4\n" : { "b" : null } } "#;
        let value: serde_json::Value = serde_json::from_str(doc).unwrap();
        let ours = parse(doc).unwrap();
        assert_eq!(ours.render(0), value.to_string());
        assert_eq!(
            ours.render(2),
            serde_json::to_string_pretty(&value).unwrap()
        );
    }

    #[test]
    fn what_is_not_json_is_refused() {
        for bad in ["", "{", "[1,]", "{'a':1}", "nul", "1 2", "\"a", "[1 2]"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err());
        let deep = format!("{}{}", "[".repeat(5_000), "]".repeat(5_000));
        assert!(parse(&deep).is_err());
    }
}

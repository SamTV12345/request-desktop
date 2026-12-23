//! `sensitive-data-masker`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool, section};
use anyhow::{Result, bail};
use std::sync::OnceLock;

// it-tools PR #1182: paste a log, get something you can put in a ticket.

/// `(label, pattern, which capture group holds the secret)`. Group 0 is the
/// whole match.
#[rustfmt::skip]
pub(crate) fn maskers() -> &'static [(&'static str, regex::Regex, usize)] {
    static P: OnceLock<Vec<(&'static str, regex::Regex, usize)>> = OnceLock::new();
    P.get_or_init(|| {
        let r = |p: &str| regex::Regex::new(p).expect("static pattern");
        vec![
            // Longest and most specific first: a JWT is also three "words".
            ("JWT",             r(r"\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*"), 0),
            ("Bearer token",    r(r"(?i)\b(bearer|basic)\s+([A-Za-z0-9._~+/=-]{8,})"), 2),
            ("Private key",     r("(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----"), 0),
            ("AWS access key",  r(r"\b(?:AKIA|ASIA|AGPA|AIDA)[0-9A-Z]{12,16}\b"), 0),
            ("GitHub token",    r(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b"), 0),
            ("API key",         r(r"\b(?:xox[abeprs]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{30,}|glpat-[0-9A-Za-z_-]{16,}|github_pat_[0-9A-Za-z_]{20,}|sk[-_][0-9A-Za-z_-]{16,})"), 0),
            // Any name that ends in the word: `access_token`, `DB_PASSWORD`.
            ("Credential pair", r(r#"(?i)([a-z0-9_.-]*(?:password|passwd|passphrase|pwd|secret|api[_-]?key|private[_-]?key|access[_-]?key|token))["']?\s*[:=]\s*["']?([^"'\s,;}&]+)"#), 2),
            // Before the e-mail rule, which would take `password@host` for one.
            ("URL password",    r(r"(?i)\b[a-z][a-z0-9+.-]*://[^\s:/@]*:([^\s/@]+)@"), 1),
            // Before the card rule, which would leave the country code standing.
            ("IBAN",            r(r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,3})?\b"), 0),
            ("Card number",     r(r"\b(?:\d[ -]?){12,18}\d\b"), 0),
            ("Email",           r(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b"), 0),
            ("IPv4",            r(r"\b(?:\d{1,3}\.){3}\d{1,3}\b"), 0),
            // All eight groups, or a `::` somewhere: a clock time has neither.
            ("IPv6",            r(r"(?i)\b(?:(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}|(?:[0-9a-f]{1,4}:){1,6}(?::[0-9a-f]{1,4}){1,6})\b"), 0),
        ]
    })
}

pub(crate) fn mask_value(value: &str, keep: usize, ch: char) -> String {
    let chars: Vec<char> = value.chars().collect();
    let hidden = chars.len().saturating_sub(keep);
    let mut out: String = std::iter::repeat_n(ch, hidden).collect();
    out.extend(chars[hidden..].iter());
    out
}

pub(crate) fn sensitive_masker(a: &Args) -> Result<String> {
    let input = s(a, "input", "");
    if input.trim().is_empty() {
        bail!("paste the log, config or payload to mask");
    }
    let keep = n(a, "reveal", 0).clamp(0, 8) as usize;
    let ch = s(a, "maskChar", "*").chars().next().unwrap_or('*');

    let mut text = input.to_string();
    let mut found: Vec<String> = Vec::new();
    for (label, re, group) in maskers() {
        let mut hits = 0usize;
        text = re
            .replace_all(&text, |caps: &regex::Captures| {
                let Some(secret) = caps.get(*group) else {
                    return caps[0].to_string();
                };
                hits += 1;
                let whole = &caps[0];
                let start = secret.start() - caps.get(0).expect("group 0").start();
                format!(
                    "{}{}{}",
                    &whole[..start],
                    mask_value(secret.as_str(), keep, ch),
                    &whole[start + secret.as_str().len()..]
                )
            })
            .into_owned();
        if hits > 0 {
            found.push(format!("{label}: {hits}"));
        }
    }
    if found.is_empty() {
        found.push(
            "nothing matched — the text is already clean, or the secret has an unusual shape"
                .into(),
        );
    }
    Ok([
        section("Masked", Ok(text)),
        section("Found", Ok(found.join("\n"))),
    ]
    .join("\n\n"))
}

pub static TOOL: Tool = Tool {
    id: "sensitive-data-masker",
    name: "Sensitive data masker",
    description: "Mask tokens, keys, cards, emails and IPs in a log before pasting it anywhere.",
    category: Category::Text,
    keywords: &[
        "mask",
        "redact",
        "secret",
        "log",
        "anonymise",
        "sanitize",
        "pii",
    ],
    fields: &[
        Field::area("input", "Text"),
        Field::text("maskChar", "Mask character"),
        Field::number("reveal", "Reveal last N characters", "0"),
    ],
    kind: Kind::Pure,
    run: sensitive_masker,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(text: &str) -> String {
        let args: Args = [("input".to_string(), text.to_string())].into();
        sensitive_masker(&args).unwrap()
    }

    #[test]
    fn nothing_secret_is_left_standing() {
        for (line, secret) in [
            ("postgres://app:hunter2@db/x", "hunter2"),
            ("access_token=abc.def", "abc.def"),
            ("DB_PASSWORD: 'pw1'", "pw1"),
            ("from 2001:db8::17 port 5", "2001:db8::17"),
            ("at 2001:db8:0:0:0:0:0:17", "2001:db8:0:0:0:0:0:17"),
            ("IBAN DE89 3704 0044 0532 0130 00", "3704"),
            ("IBAN DE89370400440532013000", "0532"),
            ("glpat-abcdefghij0123456789", "abcdefghij"),
        ] {
            let out = masked(line);
            assert!(!out.contains(secret), "{line} -> {out}");
        }
    }

    #[test]
    fn an_ordinary_line_is_left_alone() {
        let line = "2026-12-23 12:30:45 v1.2.3 GET https://a.de:8080/x?y=1 200 in 15ms std::vec";
        assert!(masked(line).contains(line), "{}", masked(line));
    }
}

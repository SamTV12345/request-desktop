//! Colouring for the text surfaces: JSON tokens and `{{variables}}`.
//!
//! Line by line and without a parser. A JSON string cannot span lines, so one line
//! is all the context a token needs, and a body that is not valid yet — which is
//! what a body being typed is — still gets its colours.
use crate::theme::Theme;
use gpui::{Font, Hsla, TextRun};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Syntax {
    /// One colour, for text that is content and not code.
    #[default]
    None,
    /// Only `{{variables}}`.
    Vars,
    /// JSON, with `{{variables}}` in it.
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Key,
    Str,
    Literal,
    Var,
}

/// The coloured spans of `line`, in order and not overlapping.
fn spans(line: &str, syntax: Syntax) -> Vec<(Range<usize>, Token)> {
    let mut out = Vec::new();
    match syntax {
        Syntax::None => {}
        Syntax::Vars => vars(line, 0..line.len(), None, &mut out),
        Syntax::Json => json(line, &mut out),
    }
    out
}

/// `line[range]` as `base`, with the variables in it standing out.
fn vars(
    line: &str,
    range: Range<usize>,
    base: Option<Token>,
    out: &mut Vec<(Range<usize>, Token)>,
) {
    let mut at = range.start;
    while let Some(open) = line[at..range.end].find("{{").map(|i| at + i) {
        let Some(end) = line[open..range.end].find("}}").map(|i| open + i + 2) else {
            break;
        };
        if let Some(base) = base.filter(|_| open > at) {
            out.push((at..open, base));
        }
        out.push((open..end, Token::Var));
        at = end;
    }
    if let Some(base) = base.filter(|_| range.end > at) {
        out.push((at..range.end, base));
    }
}

fn json(line: &str, out: &mut Vec<(Range<usize>, Token)>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'"' {
                i += if bytes[i] == b'\\' { 2 } else { 1 };
            }
            i = (i + 1).min(bytes.len());
            while !line.is_char_boundary(i) {
                i += 1;
            }
            let key = line[i..].trim_start().starts_with(':');
            let token = if key { Token::Key } else { Token::Str };
            vars(line, start..i, Some(token), out);
        } else if line[i..].starts_with("{{")
            && let Some(len) = line[i..].find("}}")
        {
            i += len + 2;
            out.push((start..i, Token::Var));
        } else if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' {
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || b"+-.".contains(&bytes[i]))
            {
                i += 1;
            }
            out.push((start..i, Token::Literal));
        } else {
            i += 1;
            while !line.is_char_boundary(i) {
                i += 1;
            }
        }
    }
}

/// `line` as text runs. They always add up to the line's length, which is what the
/// shaper requires.
pub(super) fn runs(line: &str, syntax: Syntax, font: &Font, ink: Hsla, t: Theme) -> Vec<TextRun> {
    let run = |len: usize, color: Hsla, background_color: Option<Hsla>| TextRun {
        len,
        font: font.clone(),
        color,
        background_color,
        underline: None,
        strikethrough: None,
    };
    let mut out = Vec::new();
    let mut at = 0;
    for (range, token) in spans(line, syntax) {
        if range.start > at {
            out.push(run(range.start - at, ink, None));
        }
        let (color, ground) = match token {
            Token::Key => (t.accent_ramp.s700, None),
            Token::Str => (t.accent_2_ramp.s700, None),
            Token::Literal => (t.accent_ramp.s600, None),
            Token::Var => (t.accent_ramp.s800, Some(t.accent_ramp.s200)),
        };
        out.push(run(range.len(), color.into(), ground.map(Into::into)));
        at = range.end;
    }
    if line.len() > at {
        out.push(run(line.len() - at, ink, None));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(line: &str, syntax: Syntax) -> Vec<(&str, Token)> {
        spans(line, syntax)
            .into_iter()
            .map(|(r, t)| (&line[r], t))
            .collect()
    }

    #[test]
    fn a_key_is_told_from_a_string_and_a_variable_from_both() {
        use Token::*;
        assert_eq!(
            named(
                r#"  "id": -1.5e3, "u\"x": "a {{v}} b", "n": {{n}}, "t": true"#,
                Syntax::Json
            ),
            [
                ("\"id\"", Key),
                ("-1.5e3", Literal),
                (r#""u\"x""#, Key),
                ("\"a ", Str),
                ("{{v}}", Var),
                (" b\"", Str),
                ("\"n\"", Key),
                ("{{n}}", Var),
                ("\"t\"", Key),
                ("true", Literal),
            ]
        );
        assert_eq!(
            named("{{base}}/a?b={{c}}", Syntax::Vars),
            [("{{base}}", Var), ("{{c}}", Var)]
        );
        assert!(named("\"x\": {{y}}", Syntax::None).is_empty());
    }

    /// The shaper panics on runs that do not cover the text, so half-typed lines
    /// and multi-byte characters have to add up too.
    #[test]
    fn runs_always_cover_the_line() {
        let font = gpui::font("x");
        for line in [
            "",
            "\"",
            "\"\\",
            "\"\\ü",
            "{{",
            "}}{{",
            "ü: \"ö{{ä\"",
            "{{a}}",
            "é",
        ] {
            for syntax in [Syntax::None, Syntax::Vars, Syntax::Json] {
                let total: usize = runs(line, syntax, &font, gpui::black(), Theme::dark())
                    .iter()
                    .map(|r| r.len)
                    .sum();
                assert_eq!(total, line.len(), "{line:?} {syntax:?}");
            }
        }
    }
}

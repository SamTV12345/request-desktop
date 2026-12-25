//! `mime-encoder-decoder` — it-tools PR #930.
//!
//! The two encodings a mail header or an SMTP transcript is full of:
//! quoted-printable (RFC 2045) and encoded-words (RFC 2047).

use crate::*;
use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::fmt::Write as _;

/// Quoted-printable, with the 76-column soft line breaks the RFC asks for.
pub(crate) fn qp_encode(text: &str) -> String {
    let mut out = String::new();
    let mut column = 0;
    for byte in text.as_bytes() {
        let piece = match byte {
            // Printable ASCII except `=`, which always escapes.
            b'!'..=b'<' | b'>'..=b'~' | b' ' | b'\t' => (*byte as char).to_string(),
            b'\n' => {
                out.push_str("\r\n");
                column = 0;
                continue;
            }
            b'\r' => continue,
            _ => format!("={byte:02X}"),
        };
        if column + piece.len() > 75 {
            out.push_str("=\r\n");
            column = 0;
        }
        column += piece.len();
        out.push_str(&piece);
    }
    out
}

/// Decode into bytes: what they mean is for the charset to say.
fn qp_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '=' {
            let mut buf = [0u8; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        // `=` at end of line is a soft break: it disappears entirely.
        let hex: String = chars.clone().take(2).collect();
        if hex.starts_with(['\r', '\n']) {
            while matches!(chars.peek(), Some('\r' | '\n')) {
                chars.next();
            }
            continue;
        }
        match u8::from_str_radix(&hex, 16) {
            Ok(byte) => {
                chars.next();
                chars.next();
                bytes.push(byte);
            }
            Err(_) => bytes.push(b'='),
        }
    }
    bytes
}

pub(crate) fn qp_decode(text: &str) -> String {
    let bytes = qp_bytes(text);
    // A mail body does not say its charset here. What is not UTF-8 is, in
    // practice, Windows-1252: `M=FCller` from an old Outlook.
    match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_string(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(&bytes).0.into_owned(),
    }
}

/// RFC 2047 `=?UTF-8?B?…?=`, used for a Subject line that is not ASCII.
fn encoded_word(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    format!("=?UTF-8?B?{}?=", STANDARD.encode(text))
}

/// `charset`, `encoding` and what follows, of the text after a `=?`.
fn word_head(text: &str) -> Option<(&str, &str, &str)> {
    let (charset, rest) = text.split_once('?')?;
    let (enc, body) = rest.split_once('?')?;
    // A charset may carry a language: `utf-8*de`.
    let charset = charset.split('*').next().unwrap_or(charset);
    (enc.len() == 1 && !charset.is_empty() && !charset.contains(char::is_whitespace))
        .then_some((charset, enc, body))
}

/// Decode every encoded-word in a header, leaving the rest of the line alone.
pub(crate) fn decode_words(header: &str) -> String {
    let mut out = String::new();
    let mut rest = header;
    let mut after_word = false;
    while let Some(start) = rest.find("=?") {
        // White space between two encoded words only folds the line; it is not
        // part of the text (RFC 2047, 6.2).
        if !(after_word && rest[..start].trim().is_empty()) {
            out.push_str(&rest[..start]);
        }
        // Past charset and encoding first: a Q payload may itself open with `=`,
        // and `?=` right after the encoding is not the end of the word.
        let Some((charset, enc, body)) = word_head(&rest[start + 2..]) else {
            out.push_str("=?");
            rest = &rest[start + 2..];
            after_word = false;
            continue;
        };
        let Some(end) = body.find("?=") else {
            rest = &rest[start..];
            break;
        };
        let payload = &body[..end];
        let bytes = if enc.eq_ignore_ascii_case("B") {
            STANDARD.decode(payload).ok()
        } else if enc.eq_ignore_ascii_case("Q") {
            // Q is quoted-printable with `_` standing in for a space.
            Some(qp_bytes(&payload.replace('_', " ")))
        } else {
            None
        };
        // The word names its charset; an unknown name leaves the word as it is.
        let decoded = bytes.and_then(|b| {
            let encoding = encoding_rs::Encoding::for_label(charset.as_bytes())?;
            Some(encoding.decode(&b).0.into_owned())
        });
        let whole = &rest[start..rest.len() - body.len() + end + 2];
        rest = &body[end + 2..];
        match decoded {
            Some(text) => {
                out.push_str(&text);
                after_word = true;
            }
            None => {
                out.push_str(whole);
                after_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

fn mime(a: &Args) -> Result<String> {
    let text = s(a, "text", "");
    let encoded = s(a, "encoded", "");
    if text.is_empty() && encoded.is_empty() {
        anyhow::bail!("enter text to encode, or a quoted-printable/encoded-word string to decode");
    }
    let mut panels = Vec::new();
    if !text.is_empty() {
        let mut forms = String::new();
        let _ = writeln!(forms, "{}", qp_encode(text));
        panels.push(section("Quoted-printable", Ok(forms)));
        panels.push(section(
            "Encoded-word (header)",
            Ok(format!("{}\n", encoded_word(text))),
        ));
    }
    if !encoded.is_empty() {
        // One or the other, never both in a row: what an encoded word says may
        // itself contain `=C3`, and that is text by then.
        let words = decode_words(encoded);
        let decoded = if words == encoded {
            qp_decode(encoded)
        } else {
            words
        };
        panels.push(section("Decoded", Ok(format!("{decoded}\n"))));
    }
    Ok(panels.join("\n\n"))
}

pub static TOOL: Tool = Tool {
    id: "mime-encoder-decoder",
    name: "MIME encoder/decoder",
    description: "Quoted-printable and RFC 2047 encoded-words — the two things a mail header is full of.",
    category: Category::Converter,
    keywords: &[
        "mime",
        "quoted-printable",
        "rfc2047",
        "email",
        "header",
        "subject",
        "encode",
    ],
    fields: &[
        Field::area("text", "Text"),
        Field::area("encoded", "Quoted-printable or =?UTF-8?B?…?="),
    ],
    kind: Kind::Pure,
    run: mime,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    #[test]
    fn a_word_is_read_in_the_charset_it_names() {
        assert_eq!(decode_words("=?ISO-8859-1?Q?M=FCller?="), "Müller");
        assert_eq!(
            decode_words("=?iso-8859-1?q?Gr=FC=DFe?=\r\n =?UTF-8?B?8J+Yig==?= x"),
            "Grüße😊 x"
        );
        assert_eq!(decode_words("=?utf-8?Q?=C3=A4?="), "ä");
        assert_eq!(decode_words("=?klingon?Q?a?="), "=?klingon?Q?a?=");
        for cut in ["=?", "=?utf-8?Q?a", "a =? b", "=?a?b"] {
            assert_eq!(decode_words(cut), cut);
        }
        assert_eq!(qp_decode("M=FCller"), "Müller");
    }

    #[test]
    fn quoted_printable_round_trips() {
        let out = ok("mime-encoder-decoder", &[("text", "Grüße = Preis 5€")]);
        assert!(
            out.contains("Gr=C3=BC=C3=9Fe =3D Preis 5=E2=82=AC"),
            "{out}"
        );
        assert_eq!(
            qp_decode(&qp_encode("Grüße = Preis 5€")),
            "Grüße = Preis 5€"
        );
        // Soft line breaks disappear on the way back.
        assert_eq!(qp_decode("a=\r\nb"), "ab");
        // A long line gets folded under 76 columns.
        let long = qp_encode(&"ä".repeat(40));
        assert!(long.lines().all(|l| l.len() <= 76), "{long}");
        assert_eq!(qp_decode(&long), "ä".repeat(40));
    }

    #[test]
    fn encoded_words_in_a_real_subject_line() {
        let out = ok("mime-encoder-decoder", &[("text", "Grüße")]);
        assert!(out.contains("=?UTF-8?B?R3LDvMOfZQ==?="), "{out}");
        // Both encodings decode, and the surrounding plain text survives.
        let subject = "Re: =?UTF-8?B?R3LDvMOfZQ==?= and =?utf-8?Q?caf=C3=A9_bar?= today";
        assert_eq!(decode_words(subject), "Re: Grüße and café bar today");
        let decoded = ok("mime-encoder-decoder", &[("encoded", subject)]);
        assert!(
            decoded.contains("Re: Grüße and café bar today"),
            "{decoded}"
        );
        // Something that only looks like an encoded word is left alone.
        assert_eq!(decode_words("a =?nonsense?= b"), "a =?nonsense?= b");
        assert!(run("mime-encoder-decoder", &[]).is_err());
    }
}

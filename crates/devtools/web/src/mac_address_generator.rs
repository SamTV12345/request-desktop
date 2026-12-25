//! `mac-address-generator`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool, arg};
use anyhow::{Result, bail};
use std::fmt::Write as _;

/// Port of `splitPrefix`: split on non-hex separators, or group by two when the
/// prefix is bare hex. Odd trailing nibbles get zero-padded on the left.
pub(crate) fn split_prefix(prefix: &str) -> Vec<String> {
    let pad = |s: &str| format!("{s:0>2}");
    if prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        prefix
            .chars()
            .collect::<Vec<_>>()
            .chunks(2)
            .map(|c| pad(&c.iter().collect::<String>()))
            .collect()
    } else {
        prefix
            .split(|c: char| !c.is_ascii_hexdigit())
            .filter(|s| !s.is_empty())
            .map(pad)
            .collect()
    }
}

pub(crate) fn mac_address_generator(args: &Args) -> Result<String> {
    let t = tool("mac-address-generator");
    let raw = arg(args, t, "prefix").trim();
    // Anything else used to be dropped without a word, and the address came out
    // with a prefix nobody asked for.
    if let Some(c) = raw
        .chars()
        .find(|c| !c.is_ascii_hexdigit() && !matches!(c, ':' | '-' | '.' | ' '))
    {
        bail!("{c:?} is not a hexadecimal digit");
    }
    let prefix = split_prefix(raw);
    if let Some(group) = prefix.iter().find(|g| g.len() > 2) {
        bail!("{group:?} is longer than one byte");
    }
    if prefix.len() > 6 {
        bail!("prefix is longer than a MAC address");
    }
    let separator = arg(args, t, "separator");
    let uppercase = arg(args, t, "uppercase") == "true";
    let count: usize = arg(args, t, "quantity").trim().parse().unwrap_or(1);
    // it-tools caps the quantity input at 100.
    if !(1..=100).contains(&count) {
        bail!("quantity must be between 1 and 100");
    }
    let mut out = String::new();
    for _ in 0..count {
        let mut bytes = prefix.clone();
        if bytes.is_empty() {
            // Locally administered and unicast: an address no vendor owns, and
            // one an interface can have. Half of all random bytes would make a
            // multicast address, which none can.
            let first = rand::random_range(0..=255u8) & !1 | 2;
            bytes.push(format!("{first:02x}"));
        }
        while bytes.len() < 6 {
            bytes.push(format!("{:02x}", rand::random_range(0..=255u8)));
        }
        let mac = bytes.join(separator);
        let _ = writeln!(out, "{}", if uppercase { mac.to_uppercase() } else { mac });
    }
    Ok(out)
}

pub static TOOL: Tool = Tool {
    id: "mac-address-generator",
    name: "MAC address generator",
    description: "Generate random MAC addresses, optionally with a fixed vendor prefix.",
    category: Category::Network,
    keywords: &["mac", "address", "generator", "random", "prefix"],
    fields: &[
        Field::number("quantity", "Quantity", "1"),
        Field {
            key: "prefix",
            label: "MAC address prefix",
            kind: crate::FieldKind::Text,
            default: "64:16:7F",
            options: &[],
        },
        // it-tools' fourth separator option is "None", i.e. no separator.
        Field::select("separator", "Separator", &[":", "-", ".", ""], ":"),
        Field::bool("uppercase", "Uppercase", "true"),
    ],
    kind: Kind::Pure,
    run: mac_address_generator,
};

#[cfg(test)]
mod tests {
    use crate::testing::*;

    #[test]
    fn without_a_prefix_the_address_is_local_and_unicast() {
        let out = run(
            "mac-address-generator",
            &[("quantity", "100"), ("prefix", "")],
        )
        .unwrap();
        for mac in out.lines() {
            let first = u8::from_str_radix(&mac[..2], 16).unwrap();
            assert_eq!(first & 0b11, 0b10, "{mac}");
        }
    }

    #[test]
    fn a_prefix_that_is_none_is_refused() {
        for prefix in ["ZZ", "123:4", "00:11:22:33:44:55:66"] {
            assert!(run("mac-address-generator", &[("prefix", prefix)]).is_err());
        }
        // Cisco's notation groups by four digits.
        assert!(run("mac-address-generator", &[("prefix", "00-1A.2B")]).is_ok());
    }
}

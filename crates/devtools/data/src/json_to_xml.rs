//! `json-to-xml`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool};
use anyhow::{Result, anyhow};
use std::fmt::Write as _;

pub(crate) fn json_to_xml(args: &Args) -> Result<String> {
    let v = json(args, TOOLS[4], "input")?;
    let obj = v
        .as_object()
        .ok_or_else(|| anyhow!("XML needs a JSON object at the root"))?;
    let mut out = String::new();
    // A document has exactly one root. An object with one key that is not a list
    // brings its own; anything else gets one, or no parser would read it.
    match obj.iter().next() {
        Some((k, child)) if obj.len() == 1 && !child.is_array() && !k.starts_with('_') => {
            write_element(k, child, &mut out)?;
        }
        _ => write_element("root", &v, &mut out)?,
    }
    Ok(out)
}

/// A key as an element or attribute name. JSON allows any key, XML does not:
/// `<first name>` is an element `first` with a broken attribute.
fn xml_name(key: &str) -> String {
    let ok = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':');
    let mut name: String = key.chars().map(|c| if ok(c) { c } else { '_' }).collect();
    if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        name.insert(0, '_');
    }
    name
}

/// Escaped, and without the control characters XML 1.0 has no spelling for.
fn xml_text(s: &str) -> String {
    let s: String = s
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r' | '\u{7f}'..='\u{9f}'))
        .collect();
    quick_xml::escape::escape(s.as_str()).into_owned()
}

/// xml-js "compact" convention: `_attributes` becomes attributes, `_text` the
/// text node, every other key a child element (arrays repeat the element).
pub(crate) fn write_element(name: &str, value: &serde_json::Value, out: &mut String) -> Result<()> {
    if name == "_attributes" || name == "_text" {
        return Ok(());
    }
    if let serde_json::Value::Array(items) = value {
        for item in items {
            write_element(name, item, out)?;
        }
        return Ok(());
    }
    let esc = xml_text;
    let name = &xml_name(name);
    let obj = match value {
        serde_json::Value::Object(o) => o,
        scalar => {
            let text = scalar_text(scalar);
            let _ = write!(out, "<{name}>{}</{name}>", esc(&text));
            return Ok(());
        }
    };
    let _ = write!(out, "<{name}");
    if let Some(serde_json::Value::Object(attrs)) = obj.get("_attributes") {
        for (k, v) in attrs {
            let _ = write!(out, " {}=\"{}\"", xml_name(k), esc(&scalar_text(v)));
        }
    }
    let mut body = String::new();
    if let Some(text) = obj.get("_text") {
        body.push_str(&esc(&scalar_text(text)));
    }
    for (k, child) in obj {
        write_element(k, child, &mut body)?;
    }
    if body.is_empty() {
        out.push_str("/>");
    } else {
        let _ = write!(out, ">{body}</{name}>");
    }
    Ok(())
}

pub(crate) fn scalar_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub static TOOL: Tool = Tool {
    id: "json-to-xml",
    name: "JSON to XML",
    description: "Convert JSON to XML (xml-js compact convention).",
    category: Category::Converter,
    keywords: &["json", "xml", "convert"],
    fields: &[Field::area("input", "JSON")],
    kind: Kind::Pure,
    run: json_to_xml,
};

#[cfg(test)]
mod tests {
    use crate::testing::*;

    #[test]
    fn the_result_is_a_document_a_parser_reads() {
        let xml = |json| ok("json-to-xml", &[("input", json)]);
        assert_eq!(
            xml(r#"{"a b":1,"1x":[1,2],"@id":"\u0001q"}"#),
            "<root><a_b>1</a_b><_1x>1</_1x><_1x>2</_1x><_id>q</_id></root>"
        );
        assert_eq!(xml(r#"{"a":[1,2]}"#), "<root><a>1</a><a>2</a></root>");
        assert_eq!(xml(r#"{"a":{"b":1}}"#), "<a><b>1</b></a>");
    }
}

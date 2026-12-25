//! Helpers shared by the tools in this crate.

use crate::{Args, Tool, arg};
use anyhow::{Context, Result, bail};

pub(crate) fn json(args: &Args, tool: &Tool, key: &str) -> Result<serde_json::Value> {
    let raw = arg(args, tool, key).trim();
    if raw.is_empty() {
        bail!("no JSON input");
    }
    serde_json::from_str(raw).context("invalid JSON")
}

/// Parse YAML, naming the place it went wrong.
///
/// it-tools PR #957: "invalid YAML" on its own leaves you scanning a hundred
/// lines by eye. The parser already knows the position, so quote it. Some
/// errors (`JSON number out of range`) carry a location but do not print one,
/// which is why it is spelled out here rather than left to `Display`.
///
/// Every document of the stream: a Kubernetes manifest is rarely just one. The
/// empty ones, after a trailing `---`, are not counted.
pub(crate) fn yaml_docs(raw: &str) -> Result<Vec<serde_norway::Value>> {
    use serde::Deserialize as _;
    let mut docs = Vec::new();
    for doc in serde_norway::Deserializer::from_str(raw) {
        docs.push(serde_norway::Value::deserialize(doc).map_err(yaml_error)?);
    }
    if docs.len() > 1 {
        docs.retain(|d| !d.is_null());
    }
    Ok(docs)
}

fn yaml_error(e: serde_norway::Error) -> anyhow::Error {
    match e.location() {
        Some(l) if !e.to_string().contains("line") => {
            anyhow::anyhow!(
                "invalid YAML at line {}, column {}: {e}",
                l.line(),
                l.column()
            )
        }
        _ => anyhow::anyhow!("invalid YAML: {e}"),
    }
}

/// A YAML value as JSON: `<<` is merged, a key that is no string becomes one, and
/// a tag (`!Ref x`) leaves its value.
fn yaml_json(v: serde_norway::Value) -> Result<serde_json::Value> {
    use serde_json::Value;
    use serde_norway::Value as Yaml;
    Ok(match v {
        Yaml::Sequence(a) => a.into_iter().map(yaml_json).collect::<Result<_>>()?,
        Yaml::Mapping(m) => {
            let mut out = serde_json::Map::new();
            for (k, v) in m {
                let key = match k {
                    Yaml::String(s) => s,
                    Yaml::Null => "null".into(),
                    Yaml::Bool(b) => b.to_string(),
                    Yaml::Number(n) => n.to_string(),
                    _ => bail!("a list or a mapping cannot be a key in JSON"),
                };
                out.insert(key, yaml_json(v)?);
            }
            Value::Object(out)
        }
        Yaml::Tagged(t) => yaml_json(t.value)?,
        plain => serde_json::to_value(plain)?,
    })
}

pub(crate) fn yaml(args: &Args, tool: &Tool, key: &str) -> Result<serde_json::Value> {
    let raw = arg(args, tool, key).trim();
    if raw.is_empty() {
        bail!("no YAML input");
    }
    let mut docs = Vec::new();
    for mut doc in yaml_docs(raw)? {
        doc.apply_merge().map_err(yaml_error)?;
        docs.push(yaml_json(doc)?);
    }
    // Several documents are a list of them.
    Ok(if docs.len() == 1 {
        docs.remove(0)
    } else {
        serde_json::Value::Array(docs)
    })
}

pub(crate) fn toml_value(args: &Args, tool: &Tool, key: &str) -> Result<serde_json::Value> {
    let raw = arg(args, tool, key).trim();
    if raw.is_empty() {
        bail!("no TOML input");
    }
    let table: toml::Table = toml::from_str(raw).context("invalid TOML")?;
    Ok(toml_json(toml::Value::Table(table)))
}

/// By hand and not through serde: TOML's dates have no JSON type, and serde hands
/// them over as `{"$__toml_private_datetime": "2024-01-01"}`.
fn toml_json(v: toml::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => i.into(),
        // `nan` and `inf` are TOML and not JSON; their names are what is left.
        toml::Value::Float(f) => serde_json::Number::from_f64(f)
            .map_or_else(|| Value::String(f.to_string()), Value::Number),
        toml::Value::Boolean(b) => b.into(),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => a.into_iter().map(toml_json).collect(),
        toml::Value::Table(t) => {
            Value::Object(t.into_iter().map(|(k, v)| (k, toml_json(v))).collect())
        }
    }
}

/// Text that stays text only in quotes, because YAML 1.1 reads it as something
/// else: `no` is false, `2024-01-01` a date, `22:22` a number to the base 60.
///
/// The emitter follows YAML 1.2, where all of these are plain strings. PyYAML,
/// Ansible and Ruby still follow 1.1, and quotes are right for both.
const YAML_11: &str = r"(?i:y|n|yes|no|on|off|true|false|null|~)|\d{4}-\d\d?-\d\d?(?:[Tt ][0-9:. Zz+-]+)?|[-+]?\d[\d_]*(?::[0-5]?\d)+(?:\.\d*)?|[-+]?\d[\d_]*_[\d_]*|0o?[0-7]+";

fn is_yaml_11(s: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(&format!("^(?:{YAML_11})$")).expect("static regex"))
        .is_match(s)
}

/// Text that is carried through the YAML library as a placeholder, because the
/// library would write it differently, and put back afterwards.
pub(crate) struct Shield {
    tag: String,
    kept: Vec<String>,
}

impl Shield {
    /// `text` is everything the placeholder must not occur in.
    pub(crate) fn new(text: &str) -> Self {
        let mut tag = "RPKEEP".to_string();
        while text.contains(&tag) {
            tag.push('Q');
        }
        Self {
            tag,
            kept: Vec::new(),
        }
    }

    pub(crate) fn hide(&mut self, literal: String) -> String {
        self.kept.push(literal);
        format!("{}{}Z", self.tag, self.kept.len() - 1)
    }

    pub(crate) fn restore(&self, out: &str) -> String {
        if self.kept.is_empty() {
            return out.to_string();
        }
        // One pass, so a document full of them stays linear.
        let Ok(re) = regex::Regex::new(&format!("{}([0-9]+)Z", self.tag)) else {
            return out.to_string();
        };
        re.replace_all(out, |c: &regex::Captures| {
            c[1].parse::<usize>()
                .ok()
                .and_then(|i| self.kept.get(i))
                .cloned()
                .unwrap_or_else(|| c[0].to_string())
        })
        .into_owned()
    }
}

pub(crate) fn to_yaml(v: &serde_json::Value) -> Result<String> {
    fn quote(v: &serde_json::Value, shield: &mut Shield) -> serde_json::Value {
        use serde_json::Value;
        let mut text = |s: &String| {
            if is_yaml_11(s) {
                shield.hide(format!("'{s}'"))
            } else {
                s.clone()
            }
        };
        match v {
            Value::String(s) => Value::String(text(s)),
            Value::Array(a) => a.iter().map(|x| quote(x, shield)).collect(),
            Value::Object(o) => {
                let keys: Vec<String> = o.keys().map(&mut text).collect();
                Value::Object(
                    keys.into_iter()
                        .zip(o.values().map(|x| quote(x, shield)))
                        .collect(),
                )
            }
            plain => plain.clone(),
        }
    }
    let mut shield = Shield::new(&v.to_string());
    let quoted = quote(v, &mut shield);
    let out = serde_norway::to_string(&quoted).context("cannot represent this as YAML")?;
    Ok(shield.restore(&out))
}

pub(crate) fn to_toml(v: &serde_json::Value) -> Result<String> {
    use serde_json::Value;
    /// TOML has no null. A member that is null is left out and named, since
    /// "missing" is the nearest thing TOML can say; a null in a list has a place
    /// in it, and leaving it out would move everything behind it.
    fn without_nulls(v: &Value, path: &str, left_out: &mut Vec<String>) -> Result<Value> {
        Ok(match v {
            Value::Object(o) => {
                let mut kept = serde_json::Map::new();
                for (k, x) in o {
                    let at = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    if x.is_null() {
                        left_out.push(at);
                    } else {
                        kept.insert(k.clone(), without_nulls(x, &at, left_out)?);
                    }
                }
                Value::Object(kept)
            }
            Value::Array(a) => Value::Array(
                a.iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let at = format!("{path}[{i}]");
                        if x.is_null() {
                            bail!("TOML has no null, and {at} is one");
                        }
                        without_nulls(x, &at, left_out)
                    })
                    .collect::<Result<_>>()?,
            ),
            plain => plain.clone(),
        })
    }
    if !v.is_object() {
        bail!("a TOML document is a table: the outermost value has to be an object");
    }
    let mut left_out = Vec::new();
    let kept = without_nulls(v, "", &mut left_out)?;
    let mut out = toml::to_string_pretty(&kept).context("cannot represent this as TOML")?;
    if !left_out.is_empty() {
        // `{:?}` keeps a key with a line break in it inside the comment.
        let names: Vec<String> = left_out
            .iter()
            .map(|k| format!("{k:?}").trim_matches('"').to_string())
            .collect();
        out.push_str(&format!(
            "\n# left out, TOML has no null: {}\n",
            names.join(", ")
        ));
    }
    Ok(out)
}

/// it-tools' case-converter renders all of these at once, in this order, with
/// these labels. `Paramcase` is change-case's name for kebab-case.
pub(crate) const CASES: &[(&str, &str)] = &[
    ("Lowercase", "lower"),
    ("Uppercase", "upper"),
    ("Camelcase", "camel"),
    ("Capitalcase", "capital"),
    ("Constantcase", "constant"),
    ("Dotcase", "dot"),
    ("Headercase", "header"),
    ("Nocase", "no"),
    ("Paramcase", "kebab"),
    ("Pascalcase", "pascal"),
    ("Pathcase", "path"),
    ("Sentencecase", "sentence"),
    ("Snakecase", "snake"),
    ("Mockingcase", "mock"),
];

pub(crate) fn xml_reader(s: &str) -> quick_xml::Reader<&[u8]> {
    let mut r = quick_xml::Reader::from_str(s);
    let c = r.config_mut();
    c.trim_text_start = true;
    c.trim_text_end = true;
    r
}

pub(crate) fn attrs_of(e: &quick_xml::events::BytesStart<'_>) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    for a in e.attributes() {
        let a = a.context("malformed XML attribute")?;
        let raw: String = a.value.clone().into();
        let value = quick_xml::escape::unescape(&raw)
            .map(|c| c.into_owned())
            .unwrap_or(raw);
        let key: String = a.key.into_inner().into();
        out.push((key, value));
    }
    Ok(out)
}

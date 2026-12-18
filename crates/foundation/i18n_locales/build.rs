use std::{
    collections::BTreeMap,
    env,
    fmt::{self, Write},
    fs,
    path::PathBuf,
};

use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};

enum YamlNode {
    Text(String),
    Map(BTreeMap<String, YamlNode>),
}

impl<'de> Deserialize<'de> for YamlNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;

        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = YamlNode;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or mapping")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(YamlNode::Text(value.to_owned()))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, YamlNode>()? {
                    entries.insert(key, value);
                }
                Ok(YamlNode::Map(entries))
            }
        }

        deserializer.deserialize_any(NodeVisitor)
    }
}

enum ParsedPart {
    Literal(String),
    Param(String),
}

enum ParsedTemplate {
    Static(String),
    Interpolated {
        parts: Vec<ParsedPart>,
        min_len: usize,
    },
}

impl ParsedTemplate {
    fn param_names(&self) -> Vec<String> {
        match self {
            Self::Static(_) => Vec::new(),
            Self::Interpolated { parts, .. } => {
                let mut names = Vec::new();
                for part in parts {
                    if let ParsedPart::Param(name) = part
                        && !names.contains(name)
                    {
                        names.push(name.clone());
                    }
                }
                names.sort();
                names
            }
        }
    }
}

fn is_valid_placeholder_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_template(locale: &str, key: &str, raw: &str) -> ParsedTemplate {
    let bytes = raw.as_bytes();
    let mut cursor = 0usize;
    let mut literal = String::new();
    let mut parts = Vec::new();
    let mut has_param = false;
    let mut min_len = 0usize;

    while let Some(ch) = raw[cursor..].chars().next() {
        if ch == '%' {
            if bytes.get(cursor + 1) == Some(&b'%') && bytes.get(cursor + 2) == Some(&b'{') {
                literal.push_str("%{");
                cursor += 3;
                continue;
            }
            if bytes.get(cursor + 1) == Some(&b'{') {
                let rest = &raw[cursor + 2..];
                let close_rel = rest
                    .find('}')
                    .unwrap_or_else(|| panic!("[{locale}] unclosed placeholder in key `{key}`"));
                let name = &rest[..close_rel];
                assert!(
                    !name.is_empty(),
                    "[{locale}] empty placeholder in key `{key}`"
                );
                assert!(
                    is_valid_placeholder_name(name),
                    "[{locale}] invalid placeholder `{name}` in key `{key}`"
                );
                if !literal.is_empty() {
                    min_len += literal.len();
                    parts.push(ParsedPart::Literal(std::mem::take(&mut literal)));
                }
                parts.push(ParsedPart::Param(name.to_owned()));
                has_param = true;
                cursor += 2 + close_rel + 1;
                continue;
            }
        }
        literal.push(ch);
        cursor += ch.len_utf8();
    }

    if !has_param {
        return ParsedTemplate::Static(literal);
    }

    if !literal.is_empty() {
        min_len += literal.len();
        parts.push(ParsedPart::Literal(literal));
    }

    ParsedTemplate::Interpolated { parts, min_len }
}

fn flatten_map(
    locale: &str,
    map: BTreeMap<String, YamlNode>,
    prefix: &mut String,
    out: &mut BTreeMap<String, ParsedTemplate>,
) {
    for (segment, node) in map {
        assert!(
            !segment.trim().is_empty(),
            "[{locale}] empty locale key segment"
        );
        let prev_len = prefix.len();
        if !prefix.is_empty() {
            prefix.push('.');
        }
        prefix.push_str(&segment);
        match node {
            YamlNode::Text(raw) => {
                let tpl = parse_template(locale, prefix.as_str(), &raw);
                let prev = out.insert(prefix.clone(), tpl);
                assert!(prev.is_none(), "[{locale}] duplicate key `{prefix}`");
            }
            YamlNode::Map(children) => {
                flatten_map(locale, children, prefix, out);
            }
        }
        prefix.truncate(prev_len);
    }
}

fn load_locale(locale: &str, path: &str) -> BTreeMap<String, ParsedTemplate> {
    let source = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read `{path}` for `{locale}`: {err}"));
    let root: YamlNode = serde_saphyr::from_str(&source)
        .unwrap_or_else(|err| panic!("invalid yaml in `{path}` for `{locale}`: {err}"));
    let YamlNode::Map(entries) = root else {
        panic!("root yaml node in `{path}` must be a mapping");
    };
    let mut out = BTreeMap::new();
    let mut prefix = String::new();
    flatten_map(locale, entries, &mut prefix, &mut out);
    out
}

fn emit_table(out: &mut String, name: &str, table: &BTreeMap<String, ParsedTemplate>) {
    let _ = writeln!(out, "const {name}: &[i18n::catalog::StaticEntry] = &[");
    for (key, tpl) in table {
        let _ = write!(
            out,
            "    i18n::catalog::StaticEntry {{ key: {key:?}, template: "
        );
        match tpl {
            ParsedTemplate::Static(text) => {
                let _ = writeln!(out, "i18n::template::StaticTemplate::Static({text:?}) }},");
            }
            ParsedTemplate::Interpolated { parts, min_len } => {
                let _ = write!(
                    out,
                    "i18n::template::StaticTemplate::Interpolated {{ parts: &["
                );
                for part in parts {
                    match part {
                        ParsedPart::Literal(lit) => {
                            let _ = write!(
                                out,
                                "i18n::template::StaticTemplatePart::Literal({lit:?}), "
                            );
                        }
                        ParsedPart::Param(param) => {
                            let _ = write!(
                                out,
                                "i18n::template::StaticTemplatePart::Param({param:?}), "
                            );
                        }
                    }
                }
                let _ = writeln!(out, "], min_len: {min_len} }} }},");
            }
        }
    }
    let _ = writeln!(out, "];");
}

fn main() {
    println!("cargo::rerun-if-changed=locales/en.yaml");
    println!("cargo::rerun-if-changed=locales/zh-CN.yaml");

    let en = load_locale("en", "locales/en.yaml");
    let zh = load_locale("zh-CN", "locales/zh-CN.yaml");

    let en_keys: Vec<&String> = en.keys().collect();
    let zh_keys: Vec<&String> = zh.keys().collect();
    assert_eq!(
        en_keys, zh_keys,
        "en.yaml and zh-CN.yaml must contain identical key sets"
    );

    for (key, en_tpl) in &en {
        if key.as_str() == "widget.prediction_market.date.clock" {
            continue;
        }
        let zh_tpl = zh.get(key).expect("parity key exists");
        assert_eq!(
            en_tpl.param_names(),
            zh_tpl.param_names(),
            "placeholder mismatch between en.yaml and zh-CN.yaml for key `{key}`"
        );
    }

    let mut generated = String::with_capacity(256 * 1024);
    emit_table(&mut generated, "EN_ENTRIES", &en);
    emit_table(&mut generated, "ZH_CN_ENTRIES", &zh);

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR set"));
    fs::write(out_dir.join("embedded_locales.rs"), generated).expect("write embedded_locales.rs");
}

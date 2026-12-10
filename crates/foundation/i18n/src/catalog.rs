use std::{collections::BTreeMap, fmt};

use ahash::AHashMap;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use smol_str::SmolStr;

use crate::{error::I18nError, locale::Locale, template::Template};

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

#[derive(Debug)]
pub struct I18n {
    tables: [AHashMap<SmolStr, Template>; 2],
}

impl I18n {
    pub fn from_yaml(en_yaml: &str, zh_cn_yaml: &str) -> Result<Self, I18nError> {
        let en = load_locale_yaml(Locale::En, en_yaml)?;
        let zh_cn = load_locale_yaml(Locale::ZhCn, zh_cn_yaml)?;
        Ok(Self {
            tables: [en, zh_cn],
        })
    }

    pub fn try_text(&self, locale: Locale, key: &str) -> Option<SmolStr> {
        self.tables[locale.index()]
            .get(key)
            .map(Template::render_static)
    }

    pub fn text(&self, locale: Locale, key: &str) -> SmolStr {
        self.try_text(locale, key)
            .unwrap_or_else(|| SmolStr::new(key))
    }

    pub fn try_format(
        &self,
        locale: Locale,
        key: &str,
        args: &[(&str, &dyn fmt::Display)],
    ) -> Option<SmolStr> {
        self.tables[locale.index()]
            .get(key)
            .map(|tpl| tpl.render(args))
    }

    pub fn format(&self, locale: Locale, key: &str, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        self.try_format(locale, key, args)
            .unwrap_or_else(|| SmolStr::new(key))
    }

    pub fn keys(&self, locale: Locale) -> Vec<SmolStr> {
        let mut keys: Vec<SmolStr> = self.tables[locale.index()].keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn placeholders(&self, locale: Locale, key: &str) -> Option<Vec<SmolStr>> {
        self.tables[locale.index()]
            .get(key)
            .map(Template::param_names)
    }
}

fn load_locale_yaml(
    locale: Locale,
    source: &str,
) -> Result<AHashMap<SmolStr, Template>, I18nError> {
    let root: YamlNode = serde_saphyr::from_str(source).map_err(|err| I18nError::InvalidYaml {
        locale,
        message: SmolStr::new(err.to_string()),
    })?;
    let YamlNode::Map(entries) = root else {
        return Err(I18nError::RootNotMapping { locale });
    };
    let mut out = AHashMap::with_capacity(entries.len() * 4);
    let mut prefix = String::new();
    flatten_map(locale, entries, &mut prefix, &mut out)?;
    Ok(out)
}

fn flatten_map(
    locale: Locale,
    map: BTreeMap<String, YamlNode>,
    prefix: &mut String,
    out: &mut AHashMap<SmolStr, Template>,
) -> Result<(), I18nError> {
    for (segment, node) in map {
        if segment.trim().is_empty() {
            return Err(I18nError::EmptyKey { locale });
        }
        let prev_len = prefix.len();
        if !prefix.is_empty() {
            prefix.push('.');
        }
        prefix.push_str(&segment);
        match node {
            YamlNode::Text(raw) => {
                let key = SmolStr::new(prefix.as_str());
                let tpl = Template::parse(key.as_str(), &raw)?;
                if out.insert(key.clone(), tpl).is_some() {
                    return Err(I18nError::DuplicateKey { locale, key });
                }
            }
            YamlNode::Map(children) => {
                flatten_map(locale, children, prefix, out)?;
            }
        }
        prefix.truncate(prev_len);
    }
    Ok(())
}

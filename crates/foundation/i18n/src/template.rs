use std::fmt::{self, Write};

use smol_str::SmolStr;

use crate::error::I18nError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticTemplatePart {
    Literal(&'static str),
    Param(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticTemplate {
    Static(&'static str),
    Interpolated {
        parts: &'static [StaticTemplatePart],
        min_len: usize,
    },
}

impl StaticTemplate {
    pub(crate) fn render_static(&self) -> SmolStr {
        match self {
            Self::Static(text) => SmolStr::new_static(text),
            Self::Interpolated { .. } => self.render(&[]),
        }
    }

    pub(crate) fn render(&self, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        match self {
            Self::Static(text) => SmolStr::new_static(text),
            Self::Interpolated { parts, min_len } => render_parts(
                parts.iter().map(|part| match part {
                    StaticTemplatePart::Literal(text) => (*text, false),
                    StaticTemplatePart::Param(name) => (*name, true),
                }),
                *min_len,
                args,
            ),
        }
    }

    pub(crate) fn param_names(&self) -> Vec<SmolStr> {
        match self {
            Self::Static(_) => Vec::new(),
            Self::Interpolated { parts, .. } => {
                collect_param_names(parts.iter().filter_map(|p| match p {
                    StaticTemplatePart::Literal(_) => None,
                    StaticTemplatePart::Param(name) => Some(*name),
                }))
            }
        }
    }
}

#[derive(Debug)]
pub(crate) enum TemplatePart {
    Literal(SmolStr),
    Param(SmolStr),
}

#[derive(Debug)]
pub(crate) enum Template {
    Static(SmolStr),
    Interpolated {
        parts: Box<[TemplatePart]>,
        min_len: usize,
    },
}

impl Template {
    pub(crate) fn parse(key: &str, raw: &str) -> Result<Self, I18nError> {
        let bytes = raw.as_bytes();
        let mut cursor = 0usize;
        let mut literal = String::new();
        let mut parts: Vec<TemplatePart> = Vec::new();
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
                    let Some(close_rel) = rest.find('}') else {
                        return Err(I18nError::UnclosedPlaceholder {
                            key: SmolStr::new(key),
                        });
                    };
                    let name = &rest[..close_rel];
                    if name.is_empty() {
                        return Err(I18nError::EmptyPlaceholder {
                            key: SmolStr::new(key),
                        });
                    }
                    if !is_valid_placeholder_name(name) {
                        return Err(I18nError::InvalidPlaceholder {
                            key: SmolStr::new(key),
                            name: SmolStr::new(name),
                        });
                    }
                    if !literal.is_empty() {
                        min_len += literal.len();
                        parts.push(TemplatePart::Literal(SmolStr::new(&literal)));
                        literal.clear();
                    }
                    parts.push(TemplatePart::Param(SmolStr::new(name)));
                    has_param = true;
                    cursor += 2 + close_rel + 1;
                    continue;
                }
            }
            literal.push(ch);
            cursor += ch.len_utf8();
        }

        if !has_param {
            return Ok(Self::Static(SmolStr::new(&literal)));
        }

        if !literal.is_empty() {
            min_len += literal.len();
            parts.push(TemplatePart::Literal(SmolStr::new(&literal)));
        }

        Ok(Self::Interpolated {
            parts: parts.into_boxed_slice(),
            min_len,
        })
    }

    pub(crate) fn render_static(&self) -> SmolStr {
        match self {
            Self::Static(text) => text.clone(),
            Self::Interpolated { .. } => self.render(&[]),
        }
    }

    pub(crate) fn render(&self, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        match self {
            Self::Static(text) => text.clone(),
            Self::Interpolated { parts, min_len } => render_parts(
                parts.iter().map(|part| match part {
                    TemplatePart::Literal(text) => (text.as_str(), false),
                    TemplatePart::Param(name) => (name.as_str(), true),
                }),
                *min_len,
                args,
            ),
        }
    }

    pub(crate) fn param_names(&self) -> Vec<SmolStr> {
        match self {
            Self::Static(_) => Vec::new(),
            Self::Interpolated { parts, .. } => {
                collect_param_names(parts.iter().filter_map(|p| match p {
                    TemplatePart::Literal(_) => None,
                    TemplatePart::Param(name) => Some(name.as_str()),
                }))
            }
        }
    }
}

fn render_parts<'a>(
    parts: impl Iterator<Item = (&'a str, bool)>,
    min_len: usize,
    args: &[(&str, &dyn fmt::Display)],
) -> SmolStr {
    let mut buf = String::with_capacity(min_len + args.len() * 8);
    for (text, is_param) in parts {
        if is_param {
            if let Some((_, val)) = args.iter().rev().find(|(k, _)| *k == text) {
                let _ = write!(&mut buf, "{val}");
            }
        } else {
            buf.push_str(text);
        }
    }
    SmolStr::new(&buf)
}

fn collect_param_names<'a>(params: impl Iterator<Item = &'a str>) -> Vec<SmolStr> {
    let mut names: Vec<SmolStr> = Vec::new();
    for name in params {
        if !names.iter().any(|existing| existing.as_str() == name) {
            names.push(SmolStr::new(name));
        }
    }
    names.sort();
    names
}

fn is_valid_placeholder_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

use std::fmt::{self, Write};

use smol_str::SmolStr;

use crate::error::I18nError;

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
            Self::Interpolated { parts, min_len } => {
                let mut buf = String::with_capacity(*min_len + args.len() * 8);
                for part in parts {
                    match part {
                        TemplatePart::Literal(text) => buf.push_str(text.as_str()),
                        TemplatePart::Param(name) => {
                            if let Some((_, val)) =
                                args.iter().rev().find(|(k, _)| *k == name.as_str())
                            {
                                let _ = write!(&mut buf, "{val}");
                            }
                        }
                    }
                }
                SmolStr::new(&buf)
            }
        }
    }

    pub(crate) fn param_names(&self) -> Vec<SmolStr> {
        match self {
            Self::Static(_) => Vec::new(),
            Self::Interpolated { parts, .. } => {
                let mut names = Vec::new();
                for part in parts {
                    if let TemplatePart::Param(name) = part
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

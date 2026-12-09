use crate::event::ImePreedit;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImeSession {
    pub active: bool,
    pub composition_anchor: usize,
    pub preedit: Option<ImePreedit>,
}

impl ImeSession {
    pub fn is_composing(&self) -> bool {
        self.preedit.as_ref().is_some_and(|p| !p.text.is_empty())
    }

    pub fn clear(&mut self) {
        self.preedit = None;
    }

    pub fn preedit_text(&self) -> &str {
        self.preedit.as_ref().map_or("", |p| p.text.as_str())
    }
}

pub fn sanitize_input(raw: &str, multiline: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if multiline {
                    out.push('\n');
                }
            }
            '\n' => {
                if multiline {
                    out.push('\n');
                }
            }
            '\t' => {
                if multiline {
                    out.push('\t');
                } else {
                    out.push(' ');
                }
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

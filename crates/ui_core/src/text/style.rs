use ahash::AHashMap;
use smol_str::SmolStr;

use crate::{
    color::Color,
    math::{LogicalPx, px},
    style::{FontSlant, InheritedStyle},
    tree::NodeId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextAlign {
    #[default]
    Start,
    Center,
    End,
    Justify,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextWrap {
    NoWrap,
    #[default]
    Word,
    Anywhere,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextOverflow {
    #[default]
    Clip,
    Ellipsis,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextDecoration {
    pub underline: bool,
    pub strikethrough: bool,
    pub color: Option<Color>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub font_family: SmolStr,
    pub font_size: LogicalPx,
    pub font_weight: u16,
    pub font_slant: FontSlant,
    pub line_height: f32,
    pub letter_spacing: LogicalPx,
    pub color: Color,
    pub align: TextAlign,
    pub wrap: TextWrap,
    pub overflow: TextOverflow,
    pub max_lines: Option<u32>,
    pub tabular_nums: bool,
    pub decoration: TextDecoration,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font_family: SmolStr::new_static("sans-serif"),
            font_size: px(14.0),
            font_weight: 400,
            font_slant: FontSlant::Normal,
            line_height: 1.35,
            letter_spacing: px(0.0),
            color: Color::WHITE,
            align: TextAlign::Start,
            wrap: TextWrap::Word,
            overflow: TextOverflow::Clip,
            max_lines: None,
            tabular_nums: false,
            decoration: TextDecoration::default(),
        }
    }
}

impl TextStyle {
    pub fn from_inherited(inherited: &InheritedStyle) -> Self {
        Self {
            font_family: inherited
                .font_family
                .clone()
                .unwrap_or_else(|| SmolStr::new_static("sans-serif")),
            font_size: inherited.font_size,
            font_weight: inherited.font_weight,
            font_slant: inherited.font_slant,
            line_height: inherited.line_height.unwrap_or(1.35),
            letter_spacing: px(0.0),
            color: inherited.foreground,
            align: TextAlign::Start,
            wrap: TextWrap::Word,
            overflow: TextOverflow::Clip,
            max_lines: None,
            tabular_nums: false,
            decoration: TextDecoration::default(),
        }
    }

    pub fn with_tabular_nums(mut self, enabled: bool) -> Self {
        self.tabular_nums = enabled;
        self
    }

    pub fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub fn with_size(mut self, size: LogicalPx) -> Self {
        self.font_size = size;
        self
    }

    pub fn with_weight(mut self, weight: u16) -> Self {
        self.font_weight = weight;
        self
    }

    pub fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub fn with_wrap(mut self, wrap: TextWrap) -> Self {
        self.wrap = wrap;
        self
    }

    pub fn with_overflow(mut self, overflow: TextOverflow) -> Self {
        self.overflow = overflow;
        self
    }

    pub fn with_max_lines(mut self, max_lines: Option<u32>) -> Self {
        self.max_lines = max_lines;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
    pub color: Option<Color>,
    pub font_weight: Option<u16>,
    pub font_slant: Option<FontSlant>,
    pub underline: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextContent {
    pub text: SmolStr,
    pub spans: Vec<TextSpan>,
    pub style_override: Option<TextStyle>,
    pub version: u64,
}

impl Default for TextContent {
    fn default() -> Self {
        Self {
            text: SmolStr::new_static(""),
            spans: Vec::new(),
            style_override: None,
            version: 1,
        }
    }
}

impl TextContent {
    pub fn plain(text: impl Into<SmolStr>) -> Self {
        Self {
            text: text.into(),
            spans: Vec::new(),
            style_override: None,
            version: 1,
        }
    }

    pub fn styled(text: impl Into<SmolStr>, style: TextStyle) -> Self {
        Self {
            text: text.into(),
            spans: Vec::new(),
            style_override: Some(style),
            version: 1,
        }
    }

    pub fn set_text(&mut self, text: impl Into<SmolStr>) -> bool {
        let next = text.into();
        if self.text == next {
            return false;
        }
        self.text = next;
        self.spans.clear();
        self.version = self.version.wrapping_add(1);
        true
    }
}

#[derive(Default)]
pub struct TextStore {
    entries: AHashMap<NodeId, TextContent>,
}

impl TextStore {
    pub fn new() -> Self {
        Self {
            entries: AHashMap::with_capacity(128),
        }
    }

    pub fn set(&mut self, node: NodeId, content: TextContent) {
        self.entries.insert(node, content);
    }

    pub fn set_plain(&mut self, node: NodeId, text: impl Into<SmolStr>) -> bool {
        let text = text.into();
        if let Some(existing) = self.entries.get_mut(&node) {
            existing.set_text(text)
        } else {
            self.entries.insert(node, TextContent::plain(text));
            true
        }
    }

    pub fn get(&self, node: NodeId) -> Option<&TextContent> {
        self.entries.get(&node)
    }

    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut TextContent> {
        self.entries.get_mut(&node)
    }

    pub fn remove(&mut self, node: NodeId) {
        self.entries.remove(&node);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

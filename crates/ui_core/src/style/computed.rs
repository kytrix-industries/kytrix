use std::sync::{Arc, OnceLock};

use smol_str::SmolStr;

use crate::{
    color::Color,
    math::{LogicalPx, px},
    style::Cursor,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontSlant {
    #[default]
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum InheritValue<T> {
    #[default]
    Unset,
    Inherit,
    Value(T),
}

impl<T: Clone> InheritValue<T> {
    pub fn resolve<'a>(&'a self, parent: &'a T) -> &'a T {
        match self {
            Self::Unset | Self::Inherit => parent,
            Self::Value(v) => v,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InheritedPatch {
    pub foreground: InheritValue<Color>,
    pub font_family: InheritValue<Option<SmolStr>>,
    pub font_size: InheritValue<LogicalPx>,
    pub font_weight: InheritValue<u16>,
    pub font_slant: InheritValue<FontSlant>,
    pub line_height: InheritValue<Option<f32>>,
    pub letter_spacing: InheritValue<LogicalPx>,
    pub visible: InheritValue<bool>,
    pub enabled: InheritValue<bool>,
    pub pointer_events: InheritValue<bool>,
    pub cursor: InheritValue<Cursor>,
}

impl InheritedPatch {
    pub fn is_empty(&self) -> bool {
        matches!(self.foreground, InheritValue::Unset)
            && matches!(self.font_family, InheritValue::Unset)
            && matches!(self.font_size, InheritValue::Unset)
            && matches!(self.font_weight, InheritValue::Unset)
            && matches!(self.font_slant, InheritValue::Unset)
            && matches!(self.line_height, InheritValue::Unset)
            && matches!(self.letter_spacing, InheritValue::Unset)
            && matches!(self.visible, InheritValue::Unset)
            && matches!(self.enabled, InheritValue::Unset)
            && matches!(self.pointer_events, InheritValue::Unset)
            && matches!(self.cursor, InheritValue::Unset)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InheritedStyle {
    pub foreground: Color,
    pub font_family: Option<SmolStr>,
    pub font_size: LogicalPx,
    pub font_weight: u16,
    pub font_slant: FontSlant,
    pub line_height: Option<f32>,
    pub letter_spacing: LogicalPx,
    pub visible: bool,
    pub enabled: bool,
    pub pointer_events: bool,
    pub cursor: Cursor,
}

impl Default for InheritedStyle {
    fn default() -> Self {
        Self {
            foreground: Color::WHITE,
            font_family: None,
            font_size: px(13.0),
            font_weight: 400,
            font_slant: FontSlant::Normal,
            line_height: None,
            letter_spacing: LogicalPx::ZERO,
            visible: true,
            enabled: true,
            pointer_events: true,
            cursor: Cursor::Default,
        }
    }
}

impl InheritedStyle {
    pub fn root_default() -> Arc<Self> {
        static ROOT: OnceLock<Arc<InheritedStyle>> = OnceLock::new();
        Arc::clone(ROOT.get_or_init(|| Arc::new(Self::default())))
    }

    pub fn derive(parent: &Arc<Self>, patch: &InheritedPatch) -> Arc<Self> {
        if patch.is_empty() {
            return Arc::clone(parent);
        }
        let next = Self {
            foreground: *patch.foreground.resolve(&parent.foreground),
            font_family: patch.font_family.resolve(&parent.font_family).clone(),
            font_size: *patch.font_size.resolve(&parent.font_size),
            font_weight: *patch.font_weight.resolve(&parent.font_weight),
            font_slant: *patch.font_slant.resolve(&parent.font_slant),
            line_height: *patch.line_height.resolve(&parent.line_height),
            letter_spacing: *patch.letter_spacing.resolve(&parent.letter_spacing),
            visible: match patch.visible {
                InheritValue::Value(v) => parent.visible && v,
                InheritValue::Unset | InheritValue::Inherit => parent.visible,
            },
            enabled: match patch.enabled {
                InheritValue::Value(v) => parent.enabled && v,
                InheritValue::Unset | InheritValue::Inherit => parent.enabled,
            },
            pointer_events: *patch.pointer_events.resolve(&parent.pointer_events),
            cursor: *patch.cursor.resolve(&parent.cursor),
        };
        if next == **parent {
            Arc::clone(parent)
        } else {
            Arc::new(next)
        }
    }

    pub fn text_metrics_changed(&self, other: &Self) -> bool {
        self.font_family != other.font_family
            || self.font_size.value().to_bits() != other.font_size.value().to_bits()
            || self.font_weight != other.font_weight
            || self.font_slant != other.font_slant
            || self.line_height.map(f32::to_bits) != other.line_height.map(f32::to_bits)
            || self.letter_spacing.value().to_bits() != other.letter_spacing.value().to_bits()
    }
}

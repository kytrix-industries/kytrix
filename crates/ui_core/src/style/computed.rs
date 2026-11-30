use bitflags::bitflags;
use smol_str::SmolStr;

use crate::{
    math::LogicalPx,
    paint::{
        color::Color,
        style::{Cursor, StylePatch},
    },
    text::TextSlant,
};

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct FieldMask: u16 {
        const FOREGROUND = 0b0000_0000_0001;
        const VISIBLE = 0b0000_0000_0010;
        const POINTER_EVENTS = 0b0000_0000_0100;
        const ENABLED = 0b0000_0000_1000;
        const CURSOR = 0b0000_0001_0000;
        const FAMILY = 0b0000_0010_0000;
        const SIZE = 0b0000_0100_0000;
        const WEIGHT = 0b0000_1000_0000;
        const STRETCH = 0b0001_0000_0000;
        const SLANT = 0b0010_0000_0000;
        const LINE_HEIGHT = 0b0100_0000_0000;
        const LETTER_SPACING = 0b1000_0000_0000;
    }
}

impl FieldMask {
    pub const TEXT: Self = Self::FAMILY
        .union(Self::SIZE)
        .union(Self::WEIGHT)
        .union(Self::STRETCH)
        .union(Self::SLANT)
        .union(Self::LINE_HEIGHT)
        .union(Self::LETTER_SPACING);

    pub const INHERITED: Self = Self::FOREGROUND
        .union(Self::VISIBLE)
        .union(Self::POINTER_EVENTS)
        .union(Self::ENABLED)
        .union(Self::CURSOR)
        .union(Self::TEXT);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CascadeValue<T> {
    #[default]
    Initial,
    Inherit,
    Value(T),
}

impl<T: Copy> CascadeValue<T> {
    #[must_use]
    pub fn value(self) -> Option<T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Initial | Self::Inherit => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InheritedText {
    pub family: CascadeValue<SmolStr>,
    pub size: CascadeValue<LogicalPx>,
    pub weight: CascadeValue<u16>,
    pub stretch: CascadeValue<u16>,
    pub slant: CascadeValue<TextSlant>,
    pub line_height: CascadeValue<f32>,
    pub letter_spacing: CascadeValue<LogicalPx>,
}

impl InheritedText {
    pub fn apply_declarations(&mut self, patch: &StylePatch) {
        let inherit = patch.inherit;
        if !inherit.contains(FieldMask::FAMILY)
            && let Some(family) = patch.text.family()
        {
            self.family = CascadeValue::Value(family.clone());
        }
        if !inherit.contains(FieldMask::SIZE)
            && let Some(size) = patch.text.size
        {
            self.size = CascadeValue::Value(size);
        }
        if !inherit.contains(FieldMask::WEIGHT)
            && let Some(weight) = patch.text.weight
        {
            self.weight = CascadeValue::Value(weight);
        }
        if !inherit.contains(FieldMask::STRETCH)
            && let Some(stretch) = patch.text.stretch()
        {
            self.stretch = CascadeValue::Value(stretch);
        }
        if !inherit.contains(FieldMask::SLANT)
            && let Some(slant) = patch.text.slant
        {
            self.slant = CascadeValue::Value(slant);
        }
        if !inherit.contains(FieldMask::LINE_HEIGHT)
            && let Some(line_height) = patch.text.line_height
        {
            self.line_height = CascadeValue::Value(line_height);
        }
        if !inherit.contains(FieldMask::LETTER_SPACING)
            && let Some(letter_spacing) = patch.text.letter_spacing
        {
            self.letter_spacing = CascadeValue::Value(letter_spacing);
        }
    }

    #[must_use]
    pub fn changed(&self, other: &Self, candidates: FieldMask) -> FieldMask {
        let mut changed = FieldMask::empty();
        if candidates.contains(FieldMask::FAMILY) && self.family != other.family {
            changed |= FieldMask::FAMILY;
        }
        if candidates.contains(FieldMask::SIZE) && self.size != other.size {
            changed |= FieldMask::SIZE;
        }
        if candidates.contains(FieldMask::WEIGHT) && self.weight != other.weight {
            changed |= FieldMask::WEIGHT;
        }
        if candidates.contains(FieldMask::STRETCH) && self.stretch != other.stretch {
            changed |= FieldMask::STRETCH;
        }
        if candidates.contains(FieldMask::SLANT) && self.slant != other.slant {
            changed |= FieldMask::SLANT;
        }
        if candidates.contains(FieldMask::LINE_HEIGHT) && self.line_height != other.line_height {
            changed |= FieldMask::LINE_HEIGHT;
        }
        if candidates.contains(FieldMask::LETTER_SPACING)
            && self.letter_spacing != other.letter_spacing
        {
            changed |= FieldMask::LETTER_SPACING;
        }
        changed
    }

    pub fn copy_from(&mut self, source: &Self, fields: FieldMask) {
        if fields.contains(FieldMask::FAMILY) {
            self.family = source.family.clone();
        }
        if fields.contains(FieldMask::SIZE) {
            self.size = source.size;
        }
        if fields.contains(FieldMask::WEIGHT) {
            self.weight = source.weight;
        }
        if fields.contains(FieldMask::STRETCH) {
            self.stretch = source.stretch;
        }
        if fields.contains(FieldMask::SLANT) {
            self.slant = source.slant;
        }
        if fields.contains(FieldMask::LINE_HEIGHT) {
            self.line_height = source.line_height;
        }
        if fields.contains(FieldMask::LETTER_SPACING) {
            self.letter_spacing = source.letter_spacing;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub foreground: CascadeValue<Option<Color>>,
    pub visible: CascadeValue<bool>,
    pub pointer_events: CascadeValue<bool>,
    pub enabled: CascadeValue<bool>,
    pub cursor: CascadeValue<Cursor>,
    pub text: InheritedText,
    pub overrides: FieldMask,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self::initial()
    }
}

impl ComputedStyle {
    #[must_use]
    pub fn initial() -> Self {
        Self {
            foreground: CascadeValue::Initial,
            visible: CascadeValue::Value(true),
            pointer_events: CascadeValue::Value(true),
            enabled: CascadeValue::Value(true),
            cursor: CascadeValue::Value(Cursor::Default),
            text: InheritedText::default(),
            overrides: FieldMask::empty(),
        }
    }

    pub fn apply_patch(&mut self, patch: &StylePatch) {
        self.overrides = patch.overrides();
        let inherit = patch.inherit;
        if !inherit.contains(FieldMask::FOREGROUND)
            && let Some(foreground) = patch.foreground
        {
            self.foreground = CascadeValue::Value(Some(foreground));
        }
        if !inherit.contains(FieldMask::VISIBLE)
            && let Some(visible) = patch.visible
        {
            self.visible = CascadeValue::Value(visible);
        }
        if !inherit.contains(FieldMask::POINTER_EVENTS)
            && let Some(pointer_events) = pointer_events_declaration(patch)
        {
            self.pointer_events = CascadeValue::Value(pointer_events);
        }
        if let Some(enabled) = enabled_declaration(patch) {
            self.enabled = CascadeValue::Value(self.enabled_value() && enabled);
        }
        if !inherit.contains(FieldMask::CURSOR)
            && let Some(cursor) = patch.cursor
        {
            self.cursor = CascadeValue::Value(cursor);
        }
        self.text.apply_declarations(patch);
    }

    #[must_use]
    pub fn foreground_value(&self) -> Option<Color> {
        match self.foreground {
            CascadeValue::Value(foreground) => foreground,
            CascadeValue::Initial | CascadeValue::Inherit => None,
        }
    }

    #[must_use]
    pub fn visible_value(&self) -> bool {
        match self.visible {
            CascadeValue::Value(visible) => visible,
            CascadeValue::Initial => true,
            CascadeValue::Inherit => true,
        }
    }

    #[must_use]
    pub fn pointer_events_value(&self) -> bool {
        match self.pointer_events {
            CascadeValue::Value(pointer_events) => pointer_events,
            CascadeValue::Initial => true,
            CascadeValue::Inherit => true,
        }
    }

    #[must_use]
    pub fn enabled_value(&self) -> bool {
        match self.enabled {
            CascadeValue::Value(enabled) => enabled,
            CascadeValue::Initial => true,
            CascadeValue::Inherit => true,
        }
    }

    #[must_use]
    pub fn cursor_value(&self) -> Cursor {
        match self.cursor {
            CascadeValue::Value(cursor) => cursor,
            CascadeValue::Initial | CascadeValue::Inherit => Cursor::Default,
        }
    }

    #[must_use]
    pub fn changed(&self, previous: &Self, candidates: FieldMask) -> FieldMask {
        let mut changed = FieldMask::empty();
        if candidates.contains(FieldMask::FOREGROUND)
            && self.foreground_value() != previous.foreground_value()
        {
            changed |= FieldMask::FOREGROUND;
        }
        if candidates.contains(FieldMask::VISIBLE)
            && self.visible_value() != previous.visible_value()
        {
            changed |= FieldMask::VISIBLE;
        }
        if candidates.contains(FieldMask::POINTER_EVENTS)
            && self.pointer_events_value() != previous.pointer_events_value()
        {
            changed |= FieldMask::POINTER_EVENTS;
        }
        if candidates.contains(FieldMask::ENABLED)
            && self.enabled_value() != previous.enabled_value()
        {
            changed |= FieldMask::ENABLED;
        }
        if candidates.contains(FieldMask::CURSOR) && self.cursor_value() != previous.cursor_value()
        {
            changed |= FieldMask::CURSOR;
        }
        changed |= self
            .text
            .changed(&previous.text, candidates & FieldMask::TEXT);
        changed
    }

    pub fn copy_from(&mut self, source: &Self, fields: FieldMask) {
        if fields.contains(FieldMask::FOREGROUND) {
            self.foreground = source.foreground;
        }
        if fields.contains(FieldMask::VISIBLE) {
            self.visible = source.visible;
        }
        if fields.contains(FieldMask::POINTER_EVENTS) {
            self.pointer_events = source.pointer_events;
        }
        if fields.contains(FieldMask::ENABLED) {
            self.enabled = source.enabled;
        }
        if fields.contains(FieldMask::CURSOR) {
            self.cursor = source.cursor;
        }
        self.text.copy_from(&source.text, fields & FieldMask::TEXT);
    }
}

#[must_use]
pub fn pointer_events_declaration(patch: &StylePatch) -> Option<bool> {
    patch.pointer_events
}

#[must_use]
pub fn visible_declaration(patch: &StylePatch) -> Option<bool> {
    if patch.inherit.contains(FieldMask::VISIBLE) {
        None
    } else {
        patch.visible
    }
}

#[must_use]
pub fn enabled_declaration(patch: &StylePatch) -> Option<bool> {
    patch.enabled
}

#[must_use]
pub fn value_declarations(patch: &StylePatch) -> FieldMask {
    let mut mask = FieldMask::empty();
    if patch.foreground.is_some() {
        mask |= FieldMask::FOREGROUND;
    }
    if patch.visible.is_some() {
        mask |= FieldMask::VISIBLE;
    }
    if pointer_events_declaration(patch).is_some() {
        mask |= FieldMask::POINTER_EVENTS;
    }
    if enabled_declaration(patch).is_some() {
        mask |= FieldMask::ENABLED;
    }
    if patch.cursor.is_some() {
        mask |= FieldMask::CURSOR;
    }
    if patch.text.family().is_some() {
        mask |= FieldMask::FAMILY;
    }
    if patch.text.size.is_some() {
        mask |= FieldMask::SIZE;
    }
    if patch.text.weight.is_some() {
        mask |= FieldMask::WEIGHT;
    }
    if patch.text.stretch().is_some() {
        mask |= FieldMask::STRETCH;
    }
    if patch.text.slant.is_some() {
        mask |= FieldMask::SLANT;
    }
    if patch.text.line_height.is_some() {
        mask |= FieldMask::LINE_HEIGHT;
    }
    if patch.text.letter_spacing.is_some() {
        mask |= FieldMask::LETTER_SPACING;
    }
    mask
}

#[must_use]
pub fn overrides(patch: &StylePatch) -> FieldMask {
    value_declarations(patch) | patch.inherit
}

#[cfg(test)]
mod tests {
    use super::{
        CascadeValue, ComputedStyle, FieldMask, enabled_declaration, overrides,
        pointer_events_declaration, value_declarations,
    };
    use crate::{
        math::px,
        paint::{color::Color, style::StylePatch},
        text::{TextSlant, TextStylePatch},
    };

    #[test]
    fn cascade_value_defaults_to_initial() {
        assert_eq!(CascadeValue::<bool>::default(), CascadeValue::Initial);
        assert_eq!(CascadeValue::Value(3u16).value(), Some(3));
        assert_eq!(CascadeValue::<u16>::Inherit.value(), None);
        assert_eq!(CascadeValue::<u16>::Initial.value(), None);
    }

    #[test]
    fn declared_values_override_and_inherit_keeps_the_inherited_value() {
        let mut parent = ComputedStyle::initial();
        parent.apply_patch(&StylePatch {
            foreground: Some(Color::WHITE),
            visible: Some(false),
            ..StylePatch::default()
        });
        let mut child = parent.clone();
        child.apply_patch(&StylePatch {
            inherit: FieldMask::FOREGROUND | FieldMask::VISIBLE,
            ..StylePatch::default()
        });
        assert_eq!(child.foreground_value(), Some(Color::WHITE));
        assert!(!child.visible_value());
        assert!(
            child
                .overrides
                .contains(FieldMask::FOREGROUND | FieldMask::VISIBLE),
            "显式 Inherit 必须计入 overrides（传播早停的数据源）"
        );

        child.apply_patch(&StylePatch {
            foreground: Some(Color::BLACK),
            ..StylePatch::default()
        });
        assert_eq!(child.foreground_value(), Some(Color::BLACK));
    }

    #[test]
    fn initial_declarations_do_not_override_the_inherited_value() {
        let mut parent = ComputedStyle::initial();
        parent.apply_patch(&StylePatch {
            foreground: Some(Color::WHITE),
            visible: Some(false),
            pointer_events: Some(false),
            cursor: Some(crate::paint::style::Cursor::Pointer),
            ..StylePatch::default()
        });
        let mut child = parent.clone();
        child.apply_patch(&StylePatch {
            text: TextStylePatch {
                size: Some(px(20.0)),
                ..TextStylePatch::default()
            },
            ..StylePatch::default()
        });
        assert_eq!(child.foreground_value(), Some(Color::WHITE));
        assert!(!child.visible_value());
        assert!(!child.pointer_events_value());
        assert_eq!(child.cursor_value(), crate::paint::style::Cursor::Pointer);
        assert_eq!(child.text.size.value(), Some(px(20.0)));
        assert_eq!(child.text.weight.value(), None);
    }

    #[test]
    fn disabled_declares_both_axes_and_enabled_true_declares_nothing_for_descendants() {
        let disabled = StylePatch {
            enabled: Some(false),
            pointer_events: Some(false),
            ..StylePatch::default()
        };
        assert_eq!(enabled_declaration(&disabled), Some(false));
        assert_eq!(pointer_events_declaration(&disabled), Some(false));
        assert!(
            value_declarations(&disabled).contains(FieldMask::ENABLED | FieldMask::POINTER_EVENTS)
        );

        let enabled = StylePatch {
            enabled: Some(true),
            ..StylePatch::default()
        };
        assert_eq!(enabled_declaration(&enabled), Some(true));
        assert_eq!(pointer_events_declaration(&enabled), None);
    }

    #[test]
    fn enabled_never_revives_below_a_disabled_ancestor() {
        let mut parent = ComputedStyle::initial();
        parent.apply_patch(&StylePatch {
            enabled: Some(false),
            pointer_events: Some(false),
            ..StylePatch::default()
        });
        let mut child = parent.clone();
        child.apply_patch(&StylePatch {
            enabled: Some(true),
            pointer_events: Some(true),
            ..StylePatch::default()
        });
        assert!(
            !child.enabled_value(),
            "enabled 不可恢复（祖先 disabled 不可复活）"
        );
        assert!(
            child.pointer_events_value(),
            "pointer_events 可被后代显式覆盖"
        );
    }

    #[test]
    fn text_mask_covers_every_inherited_text_field() {
        let fields = [
            FieldMask::FAMILY,
            FieldMask::SIZE,
            FieldMask::WEIGHT,
            FieldMask::STRETCH,
            FieldMask::SLANT,
            FieldMask::LINE_HEIGHT,
            FieldMask::LETTER_SPACING,
        ];
        for field in fields {
            assert!(FieldMask::TEXT.contains(field));
            assert!(FieldMask::INHERITED.contains(field));
        }
        let patch = StylePatch {
            text: TextStylePatch::new(px(18.0))
                .with_family(smol_str::SmolStr::new_static("Inter"))
                .with_weight(600)
                .with_stretch(120)
                .with_slant(TextSlant::Italic)
                .with_line_height(1.4)
                .with_letter_spacing(px(0.5)),
            ..StylePatch::default()
        };
        assert_eq!(value_declarations(&patch), FieldMask::TEXT);
        assert_eq!(overrides(&patch), FieldMask::TEXT);
    }
}

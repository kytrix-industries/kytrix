use core::ops::Range;

use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    math::{DevicePixelRatio, LogicalPx, LogicalRect, LogicalSize, px},
    paint::{color::Color, primitive::GlyphQuad},
    resources::ResourceId,
    style::computed::InheritedText,
};

pub(crate) mod atlas;
pub(crate) mod cache;
pub(crate) mod context;
pub(crate) mod fast_path;
pub(crate) mod inline_flow;
pub(crate) mod keys;
pub(crate) mod raster;
pub(crate) mod shape;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextSlant {
    #[default]
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextDecoration {
    pub color: Option<Color>,
    pub thickness: LogicalPx,
}

impl TextDecoration {
    #[must_use]
    pub fn is_visible(self) -> bool {
        let thickness = self.thickness.value();
        thickness.is_finite() && thickness > 0.0
    }

    fn hash_into(self, hasher: &mut ahash::AHasher) {
        use core::hash::Hash;

        self.color.map(color_bits).hash(hasher);
        self.thickness.value().to_bits().hash(hasher);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TextDecorationKind {
    Underline,
    Strikethrough,
}

impl TextDecorationKind {
    pub(crate) const ALL: [Self; 2] = [Self::Underline, Self::Strikethrough];
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextDecorations {
    pub underline: Option<TextDecoration>,
    pub strikethrough: Option<TextDecoration>,
}

impl TextDecorations {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.underline.is_none() && self.strikethrough.is_none()
    }

    pub(crate) const fn get(&self, kind: TextDecorationKind) -> Option<TextDecoration> {
        match kind {
            TextDecorationKind::Underline => self.underline,
            TextDecorationKind::Strikethrough => self.strikethrough,
        }
    }

    fn hash_into(self, hasher: &mut ahash::AHasher) {
        use core::hash::Hash;

        for kind in TextDecorationKind::ALL {
            (kind as u8).hash(hasher);
            match self.get(kind) {
                Some(decoration) => {
                    true.hash(hasher);
                    decoration.hash_into(hasher);
                }
                None => false.hash(hasher),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextBackground {
    pub color: Color,
    pub corner_radius: LogicalPx,
    pub padding_x: LogicalPx,
}

impl TextBackground {
    #[must_use]
    pub fn is_visible(self) -> bool {
        !self.color.is_transparent()
            && self.padding_x.is_finite()
            && self.padding_x >= LogicalPx::ZERO
            && self.corner_radius.is_finite()
            && self.corner_radius >= LogicalPx::ZERO
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextWrap {
    #[default]
    Wrap,
    NoWrap,
    BreakWord,
    Anywhere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextDirection {
    #[default]
    Auto,
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextOverflow {
    #[default]
    Clip,
    Ellipsis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextLineBreak {
    Loose,
    Normal,
    Strict,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextStylePatch {
    pub size: Option<LogicalPx>,
    pub weight: Option<u16>,
    pub slant: Option<TextSlant>,
    pub line_height: Option<f32>,
    pub letter_spacing: Option<LogicalPx>,
    pub color: Option<Color>,
    pub alignment: Option<TextAlign>,
    pub wrap: Option<TextWrap>,
    pub direction: Option<TextDirection>,
    pub overflow: Option<TextOverflow>,
    pub max_lines: Option<u16>,
    pub extras: Option<Box<TextStyleExtras>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThinSlice<T>(Box<[T]>);

impl<T> ThinSlice<T> {
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.0.iter()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.0
    }
}

fn thin_slice<T>(items: impl IntoIterator<Item = T>) -> Option<Box<ThinSlice<T>>> {
    let mut collected: Vec<T> = items.into_iter().collect();
    if collected.is_empty() {
        return None;
    }
    collected.shrink_to_fit();
    Some(Box::new(ThinSlice(collected.into_boxed_slice())))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextStyleExtras {
    pub family: Option<SmolStr>,
    pub font_features: Option<Box<FeatureSet>>,
    pub locale: Option<SmolStr>,
    pub font_variations: Option<Box<FontVariationSet>>,
    pub stretch: Option<u16>,
    pub word_spacing: Option<LogicalPx>,
    pub line_break: Option<TextLineBreak>,
    pub decorations: TextDecorations,
    pub background: Option<TextBackground>,
}

pub type FeatureSet = ThinSlice<TextFeature>;

pub type FontVariationSet = ThinSlice<TextFontVariation>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextFontVariation {
    pub tag: [u8; 4],
    pub value: f32,
}

impl TextFontVariation {
    #[must_use]
    pub const fn new(tag: [u8; 4], value: f32) -> Self {
        Self { tag, value }
    }
}

pub type InlineBoxSet = ThinSlice<InlineBoxSpec>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextFeature {
    pub tag: [u8; 4],
    pub value: u16,
}

impl TextFeature {
    pub const TABULAR_NUMBERS: Self = Self {
        tag: *b"tnum",
        value: 1,
    };

    #[must_use]
    pub const fn new(tag: [u8; 4], value: u16) -> Self {
        Self { tag, value }
    }

    #[must_use]
    pub fn tag_str(self) -> String {
        String::from_utf8_lossy(&self.tag).into_owned()
    }
}

impl TextStylePatch {
    #[must_use]
    pub fn new(size: LogicalPx) -> Self {
        Self {
            size: Some(size),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn family(&self) -> Option<&SmolStr> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.family.as_ref())
    }

    #[must_use]
    pub fn font_features(&self) -> Option<&FeatureSet> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.font_features.as_deref())
    }

    #[must_use]
    pub fn locale(&self) -> Option<&str> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.locale.as_deref())
    }

    #[must_use]
    pub fn font_variations(&self) -> Option<&FontVariationSet> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.font_variations.as_deref())
    }

    #[must_use]
    pub fn stretch(&self) -> Option<u16> {
        self.extras.as_ref().and_then(|extras| extras.stretch)
    }

    #[must_use]
    pub fn word_spacing(&self) -> Option<LogicalPx> {
        self.extras.as_ref().and_then(|extras| extras.word_spacing)
    }

    #[must_use]
    pub fn line_break(&self) -> Option<TextLineBreak> {
        self.extras.as_ref().and_then(|extras| extras.line_break)
    }

    #[must_use]
    pub fn max_lines(&self) -> Option<u16> {
        self.max_lines.filter(|lines| *lines > 0)
    }

    #[must_use]
    pub fn decorations(&self) -> TextDecorations {
        self.extras
            .as_ref()
            .map_or_else(TextDecorations::default, |extras| extras.decorations)
    }

    #[must_use]
    pub fn background(&self) -> Option<TextBackground> {
        self.extras.as_ref().and_then(|extras| extras.background)
    }

    #[must_use]
    pub fn overflow(&self) -> TextOverflow {
        self.overflow.unwrap_or_default()
    }

    pub(crate) fn resolved(&self) -> ResolvedTextStyle {
        ResolvedTextStyle::resolve(self)
    }

    pub(crate) fn merge_inherited(&mut self, text: &InheritedText) {
        use crate::style::computed::CascadeValue;

        if self.size.is_none()
            && let CascadeValue::Value(size) = text.size
        {
            self.size = Some(size);
        }
        if self.weight.is_none()
            && let CascadeValue::Value(weight) = text.weight
        {
            self.weight = Some(weight);
        }
        if self.slant.is_none()
            && let CascadeValue::Value(slant) = text.slant
        {
            self.slant = Some(slant);
        }
        if self.line_height.is_none()
            && let CascadeValue::Value(line_height) = text.line_height
            && line_height.is_finite()
        {
            self.line_height = Some(line_height);
        }
        if self.letter_spacing.is_none()
            && let CascadeValue::Value(letter_spacing) = text.letter_spacing
        {
            self.letter_spacing = Some(letter_spacing);
        }
        if self.family().is_none()
            && let CascadeValue::Value(family) = &text.family
        {
            self.extras_mut().family = Some(family.clone());
        }
        if self.stretch().is_none()
            && let CascadeValue::Value(stretch) = text.stretch
        {
            self.extras_mut().stretch = Some(stretch);
        }
    }

    fn extras_mut(&mut self) -> &mut TextStyleExtras {
        self.extras
            .get_or_insert_with(|| Box::new(TextStyleExtras::default()))
    }

    #[must_use]
    pub fn with_font_features(mut self, features: impl IntoIterator<Item = TextFeature>) -> Self {
        let mut combined: Vec<TextFeature> = self
            .extras
            .as_ref()
            .and_then(|extras| extras.font_features.as_ref())
            .map(|existing| existing.as_slice().to_vec())
            .unwrap_or_default();
        combined.extend(features);
        self.extras_mut().font_features = thin_slice(combined);
        self
    }

    #[must_use]
    pub const fn with_size(mut self, size: LogicalPx) -> Self {
        self.size = Some(size);
        self
    }

    #[must_use]
    pub fn with_family(mut self, family: impl Into<SmolStr>) -> Self {
        self.extras_mut().family = Some(family.into());
        self
    }

    #[must_use]
    pub const fn with_weight(mut self, weight: u16) -> Self {
        self.weight = Some(weight);
        self
    }

    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    #[must_use]
    pub const fn with_slant(mut self, slant: TextSlant) -> Self {
        self.slant = Some(slant);
        self
    }

    #[must_use]
    pub const fn with_line_height(mut self, factor: f32) -> Self {
        self.line_height = Some(factor);
        self
    }

    #[must_use]
    pub const fn with_letter_spacing(mut self, spacing: LogicalPx) -> Self {
        self.letter_spacing = Some(spacing);
        self
    }

    #[must_use]
    pub const fn with_alignment(mut self, alignment: TextAlign) -> Self {
        self.alignment = Some(alignment);
        self
    }

    #[must_use]
    pub const fn with_wrap(mut self, wrap: TextWrap) -> Self {
        self.wrap = Some(wrap);
        self
    }

    #[must_use]
    pub const fn with_direction(mut self, direction: TextDirection) -> Self {
        self.direction = Some(direction);
        self
    }

    #[must_use]
    pub const fn with_overflow(mut self, overflow: TextOverflow, max_lines: u16) -> Self {
        self.overflow = Some(overflow);
        self.max_lines = Some(max_lines);
        self
    }

    #[must_use]
    pub fn with_locale(mut self, locale: impl Into<SmolStr>) -> Self {
        self.extras_mut().locale = Some(locale.into());
        self
    }

    #[must_use]
    pub fn with_font_variations(
        mut self,
        variations: impl IntoIterator<Item = TextFontVariation>,
    ) -> Self {
        let mut combined: Vec<TextFontVariation> = self
            .extras
            .as_ref()
            .and_then(|extras| extras.font_variations.as_ref())
            .map(|existing| existing.as_slice().to_vec())
            .unwrap_or_default();
        combined.extend(variations);
        self.extras_mut().font_variations = thin_slice(combined);
        self
    }

    #[must_use]
    pub fn with_stretch(mut self, stretch: u16) -> Self {
        self.extras_mut().stretch = Some(stretch);
        self
    }

    #[must_use]
    pub fn with_word_spacing(mut self, word_spacing: LogicalPx) -> Self {
        self.extras_mut().word_spacing = Some(word_spacing);
        self
    }

    #[must_use]
    pub fn with_line_break(mut self, line_break: TextLineBreak) -> Self {
        self.extras_mut().line_break = Some(line_break);
        self
    }

    #[must_use]
    pub fn with_underline(mut self, thickness: LogicalPx, color: Option<Color>) -> Self {
        self.extras_mut().decorations.underline = Some(TextDecoration { color, thickness });
        self
    }

    #[must_use]
    pub fn with_strikethrough(mut self, thickness: LogicalPx, color: Option<Color>) -> Self {
        self.extras_mut().decorations.strikethrough = Some(TextDecoration { color, thickness });
        self
    }

    #[must_use]
    pub fn with_background(mut self, background: TextBackground) -> Self {
        if background.is_visible() {
            self.extras_mut().background = Some(background);
            return self;
        }
        let empty = match self.extras.as_deref_mut() {
            Some(extras) => {
                extras.background = None;
                *extras == TextStyleExtras::default()
            }
            None => true,
        };
        if empty {
            self.extras = None;
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedTextStyle {
    pub size: LogicalPx,
    pub weight: u16,
    pub slant: TextSlant,
    pub line_height: Option<f32>,
    pub letter_spacing: LogicalPx,
    pub explicit_color: Option<Color>,
    pub alignment: TextAlign,
    pub wrap: TextWrap,
    pub direction: TextDirection,
    pub overflow: TextOverflow,
    pub max_lines: u16,
    pub extras: Option<Box<TextStyleExtras>>,
    pub runs: Box<[ResolvedTextRun]>,
}

impl ResolvedTextStyle {
    pub(crate) fn defaults() -> Self {
        Self {
            size: px(14.0),
            weight: 400,
            slant: TextSlant::Normal,
            line_height: None,
            letter_spacing: LogicalPx::ZERO,
            explicit_color: None,
            alignment: TextAlign::Start,
            wrap: TextWrap::Wrap,
            direction: TextDirection::Auto,
            overflow: TextOverflow::Clip,
            max_lines: 0,
            extras: None,
            runs: Box::new([]),
        }
    }

    pub(crate) fn resolve(patch: &TextStylePatch) -> Self {
        let mut style = Self::defaults();
        style.apply(patch);
        style
    }

    pub(crate) fn new(patch: &TextStylePatch, runs: &[TextRun]) -> Self {
        Self::resolve(patch).with_runs(runs)
    }

    pub(crate) fn resolve_run(&self, patch: &TextStylePatch) -> Self {
        let mut style = self.clone();
        style.runs = Box::new([]);
        style.explicit_color = None;
        style.apply(patch);
        style
    }

    pub(crate) fn with_runs(mut self, runs: &[TextRun]) -> Self {
        let mut resolved: Vec<ResolvedTextRun> = Vec::with_capacity(runs.len());
        for run in runs {
            resolved.push(ResolvedTextRun {
                range: run.range.clone(),
                style: self.resolve_run(&run.style),
            });
        }
        self.runs = resolved.into_boxed_slice();
        self
    }

    fn apply(&mut self, patch: &TextStylePatch) {
        if let Some(size) = patch.size {
            self.size = size;
        }
        if let Some(weight) = patch.weight {
            self.weight = weight;
        }
        if let Some(slant) = patch.slant {
            self.slant = slant;
        }
        if let Some(line_height) = patch.line_height {
            self.line_height = Some(line_height);
        }
        if let Some(letter_spacing) = patch.letter_spacing {
            self.letter_spacing = letter_spacing;
        }
        if let Some(color) = patch.color {
            self.explicit_color = Some(color);
        }
        if let Some(alignment) = patch.alignment {
            self.alignment = alignment;
        }
        if let Some(wrap) = patch.wrap {
            self.wrap = wrap;
        }
        if let Some(direction) = patch.direction {
            self.direction = direction;
        }
        if let Some(overflow) = patch.overflow {
            self.overflow = overflow;
        }
        if let Some(max_lines) = patch.max_lines {
            self.max_lines = max_lines;
        }
        if let Some(source) = &patch.extras {
            self.apply_extras(source);
        }
    }

    fn apply_extras(&mut self, source: &TextStyleExtras) {
        let target = self.extras.get_or_insert_with(Box::default);
        if let Some(family) = &source.family {
            target.family = Some(family.clone());
        }
        if let Some(features) = &source.font_features {
            target.font_features = Some(features.clone());
        }
        if let Some(locale) = &source.locale {
            target.locale = Some(locale.clone());
        }
        if let Some(variations) = &source.font_variations {
            target.font_variations = Some(variations.clone());
        }
        if source.stretch.is_some() {
            target.stretch = source.stretch;
        }
        if source.word_spacing.is_some() {
            target.word_spacing = source.word_spacing;
        }
        if source.line_break.is_some() {
            target.line_break = source.line_break;
        }
        if !source.decorations.is_empty() {
            target.decorations = source.decorations;
        }
        if let Some(background) = source.background {
            target.background = Some(background);
        }
    }

    #[must_use]
    pub fn family(&self) -> Option<&SmolStr> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.family.as_ref())
    }

    #[must_use]
    pub fn font_features(&self) -> Option<&FeatureSet> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.font_features.as_deref())
    }

    #[must_use]
    pub fn locale(&self) -> Option<&str> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.locale.as_deref())
    }

    #[must_use]
    pub fn font_variations(&self) -> Option<&FontVariationSet> {
        self.extras
            .as_ref()
            .and_then(|extras| extras.font_variations.as_deref())
    }

    #[must_use]
    pub fn stretch(&self) -> Option<u16> {
        self.extras.as_ref().and_then(|extras| extras.stretch)
    }

    #[must_use]
    pub fn word_spacing(&self) -> Option<LogicalPx> {
        self.extras.as_ref().and_then(|extras| extras.word_spacing)
    }

    #[must_use]
    pub fn line_break(&self) -> Option<TextLineBreak> {
        self.extras.as_ref().and_then(|extras| extras.line_break)
    }

    #[must_use]
    pub fn max_lines(&self) -> Option<u16> {
        (self.max_lines > 0).then_some(self.max_lines)
    }

    #[must_use]
    pub fn decorations(&self) -> TextDecorations {
        self.extras
            .as_ref()
            .map_or_else(TextDecorations::default, |extras| extras.decorations)
    }

    #[must_use]
    pub fn background(&self) -> Option<TextBackground> {
        self.extras.as_ref().and_then(|extras| extras.background)
    }

    #[must_use]
    pub const fn overflow(&self) -> TextOverflow {
        self.overflow
    }

    #[must_use]
    pub fn same_shaping_inputs(&self, other: &Self) -> bool {
        self.size.value().to_bits() == other.size.value().to_bits()
            && self.weight == other.weight
            && self.slant == other.slant
            && self.line_height.map(f32::to_bits) == other.line_height.map(f32::to_bits)
            && self.letter_spacing.value().to_bits() == other.letter_spacing.value().to_bits()
            && self.wrap == other.wrap
            && self.direction == other.direction
            && self.overflow == other.overflow
            && self.max_lines == other.max_lines
            && self.extras == other.extras
    }

    pub(crate) fn hash_into(&self, hasher: &mut ahash::AHasher) {
        use core::hash::Hash;

        self.family().hash(hasher);
        self.size.value().to_bits().hash(hasher);
        self.weight.hash(hasher);
        (self.slant as u8).hash(hasher);
        self.line_height.map(f32::to_bits).hash(hasher);
        self.letter_spacing.value().to_bits().hash(hasher);
        (self.wrap as u8).hash(hasher);
        (self.direction as u8).hash(hasher);
        (self.overflow as u8).hash(hasher);
        self.max_lines.hash(hasher);
        self.font_features().map(|set| set.as_slice()).hash(hasher);
        self.locale().hash(hasher);
        self.stretch().hash(hasher);
        self.word_spacing()
            .map(|value| value.value().to_bits())
            .hash(hasher);
        self.line_break().map(|kind| kind as u8).hash(hasher);
        self.font_variations()
            .map(|set| {
                set.iter()
                    .map(|variation| (variation.tag, variation.value.to_bits()))
                    .collect::<Vec<_>>()
            })
            .hash(hasher);
        match self.background() {
            Some(background) => {
                true.hash(hasher);
                color_bits(background.color).hash(hasher);
                background.corner_radius.value().to_bits().hash(hasher);
                background.padding_x.value().to_bits().hash(hasher);
            }
            None => false.hash(hasher),
        }
        self.decorations().hash_into(hasher);
    }

    #[cfg(test)]
    pub(crate) fn with_wrap(mut self, wrap: TextWrap) -> Self {
        self.wrap = wrap;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_direction(mut self, direction: TextDirection) -> Self {
        self.direction = direction;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_line_height(mut self, factor: f32) -> Self {
        self.line_height = Some(factor);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_letter_spacing(mut self, spacing: LogicalPx) -> Self {
        self.letter_spacing = spacing;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_stretch(mut self, stretch: u16) -> Self {
        self.extras.get_or_insert_with(Box::default).stretch = Some(stretch);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_locale(mut self, locale: impl Into<SmolStr>) -> Self {
        self.extras.get_or_insert_with(Box::default).locale = Some(locale.into());
        self
    }

    #[cfg(test)]
    pub(crate) fn with_font_features(
        mut self,
        features: impl IntoIterator<Item = TextFeature>,
    ) -> Self {
        let extras = self.extras.get_or_insert_with(Box::default);
        let mut combined: Vec<TextFeature> = extras
            .font_features
            .as_ref()
            .map(|existing| existing.as_slice().to_vec())
            .unwrap_or_default();
        combined.extend(features);
        extras.font_features = thin_slice(combined);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_font_variations(
        mut self,
        variations: impl IntoIterator<Item = TextFontVariation>,
    ) -> Self {
        let extras = self.extras.get_or_insert_with(Box::default);
        let mut combined: Vec<TextFontVariation> = extras
            .font_variations
            .as_ref()
            .map(|existing| existing.as_slice().to_vec())
            .unwrap_or_default();
        combined.extend(variations);
        extras.font_variations = thin_slice(combined);
        self
    }

    pub(crate) fn color_at(&self, range: &Range<usize>) -> Color {
        self.explicit_run_color(range)
            .or(self.explicit_color)
            .unwrap_or(Color::BLACK)
    }

    pub(crate) fn color(&self) -> Color {
        self.explicit_color.unwrap_or(Color::BLACK)
    }

    pub(crate) fn decorations_at(
        &self,
        source: crate::text::shape::StyleSource,
    ) -> TextDecorations {
        match source {
            crate::text::shape::StyleSource::Base => self.decorations(),
            crate::text::shape::StyleSource::Run(index) => self
                .runs
                .get(usize::from(index))
                .map_or_else(|| self.decorations(), |run| run.style.decorations()),
        }
    }

    pub(crate) fn explicit_run_color(&self, range: &Range<usize>) -> Option<Color> {
        self.runs
            .iter()
            .find(|run| run.range.start <= range.start && range.start < run.range.end)
            .and_then(|run| run.style.explicit_color)
    }

    pub(crate) fn source_explicit_color(
        &self,
        source: crate::text::shape::StyleSource,
    ) -> Option<Color> {
        match source {
            crate::text::shape::StyleSource::Base => self.explicit_color,
            crate::text::shape::StyleSource::Run(index) => self
                .runs
                .get(usize::from(index))
                .and_then(|run| run.style.explicit_color),
        }
    }

    pub(crate) fn background_for(
        &self,
        source: crate::text::shape::StyleSource,
    ) -> Option<TextBackground> {
        match source {
            crate::text::shape::StyleSource::Base => self.background(),
            crate::text::shape::StyleSource::Run(index) => self
                .runs
                .get(usize::from(index))
                .and_then(|run| run.style.background()),
        }
    }
}

pub(crate) fn color_bits(color: Color) -> [u32; 5] {
    let (space, [c0, c1, c2, alpha]) = match color {
        Color::Srgb { r, g, b, alpha } => (0u32, [r, g, b, alpha]),
        Color::LinearSrgb { r, g, b, alpha } => (1u32, [r, g, b, alpha]),
        Color::DisplayP3 { r, g, b, alpha } => (2u32, [r, g, b, alpha]),
        Color::Oklab { l, a, b, alpha } => (3u32, [l, a, b, alpha]),
        Color::Oklch { l, c, h, alpha } => (4u32, [l, c, h, alpha]),
    };
    [
        space,
        c0.to_bits(),
        c1.to_bits(),
        c2.to_bits(),
        alpha.to_bits(),
    ]
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub range: Range<usize>,
    pub style: TextStylePatch,
}

impl TextRun {
    #[must_use]
    pub fn new(range: Range<usize>, style: TextStylePatch) -> Self {
        Self { range, style }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextContent {
    pub text: SmolStr,
    pub style: TextStylePatch,
    runs: Option<Box<ThinSlice<TextRun>>>,
    normalized_runs: u16,
    pub inline_boxes: Box<[InlineBoxSpec]>,
}

impl TextContent {
    #[must_use]
    pub fn new(text: impl Into<SmolStr>, style: TextStylePatch) -> Self {
        Self {
            text: text.into(),
            style,
            runs: None,
            normalized_runs: 0,
            inline_boxes: Box::new([]),
        }
    }

    #[must_use]
    pub fn with_inline_boxes(mut self, boxes: impl IntoIterator<Item = InlineBoxSpec>) -> Self {
        self.inline_boxes = boxes.into_iter().collect();
        self
    }

    #[must_use]
    pub fn with_runs(self, runs: impl IntoIterator<Item = TextRun>) -> Self {
        let mut content = self;
        content.set_runs(runs);
        content
    }

    pub(crate) fn set_runs(&mut self, runs: impl IntoIterator<Item = TextRun>) {
        let (normalized, altered) = normalize_runs(&self.text, runs);
        self.normalized_runs = u16::try_from(altered).unwrap_or(u16::MAX);
        self.runs = thin_slice(normalized);
    }

    #[must_use]
    pub fn runs(&self) -> &[TextRun] {
        self.runs.as_deref().map_or(&[], |runs| runs.as_slice())
    }

    #[must_use]
    pub(crate) fn normalized_runs(&self) -> u16 {
        self.normalized_runs
    }

    pub(crate) fn clip_runs_to_text(&mut self) -> usize {
        let Some(runs) = self.runs.take() else {
            return 0;
        };
        let mut altered = 0usize;
        let mut kept: Vec<TextRun> = Vec::with_capacity(runs.len());
        for mut run in runs.iter().cloned() {
            let start = ceil_char_boundary(&self.text, run.range.start);
            let end = floor_char_boundary(&self.text, run.range.end);
            if start != run.range.start || end != run.range.end {
                altered += 1;
            }
            if start >= end {
                continue;
            }
            run.range = start..end;
            kept.push(run);
        }
        self.runs = thin_slice(kept);
        altered
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunHeader {
    pub color: Option<Color>,
    pub quads: std::sync::Arc<[GlyphQuad]>,
    pub flags: u8,
}

pub(crate) const RUN_FLAG_BLANK: u8 = 1;

impl RunHeader {
    pub(crate) fn new(color: Option<Color>, quads: std::sync::Arc<[GlyphQuad]>) -> Self {
        let flags = if quads.iter().any(|quad| quad.is_blank()) {
            RUN_FLAG_BLANK
        } else {
            0
        };
        Self {
            color,
            quads,
            flags,
        }
    }

    pub(crate) fn has_blank(&self) -> bool {
        self.flags & RUN_FLAG_BLANK != 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedTextRun {
    pub range: Range<usize>,
    pub style: ResolvedTextStyle,
}

fn normalize_runs(text: &str, runs: impl IntoIterator<Item = TextRun>) -> (Vec<TextRun>, usize) {
    let mut normalized = Vec::with_capacity(4);
    let mut altered = 0usize;
    let mut previous_end = 0usize;
    for mut run in runs {
        let raw = run.range.clone();
        let start = ceil_char_boundary(text, run.range.start).max(previous_end);
        let end = floor_char_boundary(text, run.range.end);
        if start >= end {
            altered += 1;
            continue;
        }
        if start != raw.start || end != raw.end {
            altered += 1;
        }
        run.range = start..end;
        previous_end = end;
        normalized.push(run);
    }
    (normalized, altered)
}

fn ceil_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontStack {
    families: SmallVec<[SmolStr; 8]>,
    version: u32,
}

impl FontStack {
    #[must_use]
    pub fn system_ui() -> Self {
        Self::new(
            SYSTEM_UI_FAMILIES
                .iter()
                .map(|name| SmolStr::new_static(name)),
        )
    }

    #[must_use]
    pub fn new(families: impl IntoIterator<Item = impl Into<SmolStr>>) -> Self {
        Self {
            families: families.into_iter().map(Into::into).collect(),
            version: 1,
        }
    }

    pub fn families(&self) -> impl ExactSizeIterator<Item = &str> + Clone + '_ {
        self.families.iter().map(SmolStr::as_str)
    }

    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    pub fn set_families(&mut self, families: impl IntoIterator<Item = impl Into<SmolStr>>) -> u32 {
        let next: SmallVec<[SmolStr; 8]> = families.into_iter().map(Into::into).collect();
        if next != self.families {
            self.families = next;
            self.version = self.version.wrapping_add(1);
        }
        self.version
    }
}

impl Default for FontStack {
    fn default() -> Self {
        Self::system_ui()
    }
}

pub(crate) const SYSTEM_UI_FAMILIES: &[&str] = &[
    "Segoe UI Variable Text",
    "Segoe UI",
    "SF Pro Text",
    "Helvetica Neue",
    "Noto Sans",
    "DejaVu Sans",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "PingFang SC",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "Noto Sans SC",
    "WenQuanYi Micro Hei",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum InlineAlign {
    #[default]
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InlineBoxPaint {
    Image {
        resource: ResourceId,
        modulation: Color,
    },
    Quad {
        color: Color,
        corner_radius: [LogicalPx; 4],
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineBoxSpec {
    pub id: u64,
    pub index: usize,
    pub size: LogicalSize,
    pub baseline: Option<LogicalPx>,
    pub align: InlineAlign,
    pub paint: Option<InlineBoxPaint>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShapedLine {
    pub text: SmolStr,
    pub lines: Vec<ShapedTextLine>,
    pub width: LogicalPx,
    pub height: LogicalPx,
    pub first_baseline: Option<LogicalPx>,
    pub atlas_generation: u32,
    pub color_atlas_generation: u32,
    pub font_stack_version: u32,
    pub scale: DevicePixelRatio,
}

impl ShapedLine {
    #[cfg(test)]
    #[must_use]
    pub(crate) fn empty(
        text: SmolStr,
        generation: u32,
        color_generation: u32,
        font_stack_version: u32,
        scale: DevicePixelRatio,
    ) -> Self {
        Self {
            text,
            lines: Vec::new(),
            width: LogicalPx::ZERO,
            height: LogicalPx::ZERO,
            first_baseline: None,
            atlas_generation: generation,
            color_atlas_generation: color_generation,
            font_stack_version,
            scale,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn size(&self) -> LogicalSize {
        LogicalSize::new(self.width, self.height)
    }

    #[cfg(test)]
    pub(crate) fn glyph_runs(&self) -> impl Iterator<Item = &ShapedGlyphRun> + '_ {
        self.lines.iter().flat_map(|line| {
            line.items.iter().filter_map(|item| match item {
                ShapedTextItem::GlyphRun(run) => Some(run),
                ShapedTextItem::InlineBox(_) => None,
            })
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextLineMetrics {
    pub line_height: LogicalPx,
    pub first_baseline: Option<LogicalPx>,
    pub line_count: usize,
    pub content_height: LogicalPx,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShapedTextLine {
    pub text_range: Range<usize>,
    pub baseline: LogicalPx,
    pub line_top: LogicalPx,
    pub line_height: LogicalPx,
    pub advance: LogicalPx,
    pub items: Vec<ShapedTextItem>,
    pub decorations: Vec<ShapedQuad>,
    pub backgrounds: Vec<ShapedQuad>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShapedQuad {
    pub rect: LogicalRect,
    pub color: Color,
    pub corner_radius: LogicalPx,
}

impl ShapedQuad {
    pub(crate) fn is_visible(self) -> bool {
        !self.color.is_transparent()
            && self.corner_radius.is_finite()
            && self.corner_radius >= LogicalPx::ZERO
            && !self.rect.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShapedTextItem {
    GlyphRun(ShapedGlyphRun),
    InlineBox(ShapedInlineBox),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShapedGlyphRun {
    pub color: Color,
    pub text_range: Range<usize>,
    pub quads: std::sync::Arc<[GlyphQuad]>,
}

impl ShapedGlyphRun {
    pub(crate) fn new(
        color: Color,
        text_range: Range<usize>,
        quads: std::sync::Arc<[GlyphQuad]>,
    ) -> Self {
        Self {
            color,
            text_range,
            quads,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.quads.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn positioned_glyphs(
        &self,
        scale: DevicePixelRatio,
    ) -> impl Iterator<Item = crate::paint::primitive::PositionedGlyph> + '_ {
        self.quads
            .iter()
            .copied()
            .map(move |quad| quad.positioned(scale, 0, 0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShapedInlineBox {
    pub id: u64,
    pub rect: LogicalRect,
    pub baseline: Option<LogicalPx>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextPassReport {
    pub shaped: usize,
    pub reused: usize,
    pub skipped: usize,
    pub dirty_spans: usize,
    pub fast_path_shaped: usize,
    pub fast_path_queries: usize,
    pub fast_path_ineligible: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextLayoutReport {
    pub laid: usize,
    pub reused: usize,
    pub reruns: usize,
    pub rasterized: usize,
    pub tiles_reused: usize,
    pub atlas_rebuilds: usize,
    pub atlas_evictions: usize,
    pub skipped_glyphs: usize,
    pub skipped_color_glyphs: usize,
    pub deferred_glyphs: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontStackStatus {
    Ready,
    EmptyStack,
    NoMatchingFamily,
}
#[derive(Clone, Debug, PartialEq)]
pub enum TextDiagnostic {
    MissingGlyph {
        font: SmolStr,
        glyph: u32,
        text_range: Range<usize>,
    },
    FontStackMiss {
        tried: SmolStr,
    },
    InlineBoxOffBoundary {
        id: u64,
        index: usize,
    },
    InlineBoxOverflow {
        id: u64,
        width: LogicalPx,
        available: LogicalPx,
    },
    SyntheticStyle {
        text_range: Range<usize>,
    },
    ColorGlyphMonochrome {
        font: SmolStr,
        glyph: u32,
        text_range: Range<usize>,
    },
    AtlasFull {
        skipped: usize,
    },
    CanvasTextUnresolved {
        recipes: usize,
    },
    InvalidMeasureWidth {
        width: LogicalPx,
    },
    InvalidTextRun {
        runs: usize,
    },
    TextRunClipped {
        runs: usize,
    },
    InlineBoxImageMissing {
        id: u64,
    },
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use super::{
        FontStack, InlineAlign, InlineBoxSpec, ResolvedTextStyle, ShapedLine, ShapedTextLine,
        TextContent, TextDiagnostic, TextStyleExtras, TextStylePatch, TextWrap,
    };
    use crate::{
        math::{DevicePixelRatio, LogicalSize, px},
        paint::color::Color,
    };

    #[test]
    fn text_style_patch_defaults_to_no_declarations() {
        let style = TextStylePatch::default();

        assert_eq!(style.size, None);
        assert_eq!(style.weight, None);
        assert_eq!(style.slant, None);
        assert_eq!(style.line_height, None);
        assert_eq!(style.letter_spacing, None);
        assert_eq!(style.color, None);
        assert_eq!(style.alignment, None);
        assert_eq!(style.wrap, None);
        assert_eq!(style.direction, None);
        assert_eq!(style.overflow, None);
        assert_eq!(style.max_lines, None);
        assert_eq!(style.extras, None);
        assert!(style.family().is_none());
    }

    #[test]
    fn text_style_resolution_fills_neutral_defaults() {
        let style = TextStylePatch::default().resolved();

        assert_eq!(style.size, px(14.0));
        assert_eq!(style.weight, 400);
        assert_eq!(style.alignment, super::TextAlign::Start);
        assert_eq!(style.wrap, TextWrap::Wrap);
        assert!(style.family().is_none());
        assert_eq!(style.color(), Color::BLACK);
        assert_eq!(style.explicit_color, None);
        assert_eq!(style.letter_spacing, px(0.0));
    }

    #[test]
    fn text_style_patch_is_value_semantics() {
        let style = TextStylePatch::new(px(16.0)).with_weight(700);
        let copy = style.clone();
        let changed = copy.with_color(Color::WHITE);

        assert_eq!(style.weight, Some(700), "clone must not alias");
        assert_eq!(style.color, None);
        assert_eq!(changed.color, Some(Color::WHITE));
    }

    #[test]
    fn font_stack_system_ui_contains_cjk_candidates() {
        let stack = FontStack::system_ui();
        let names: Vec<&str> = stack.families().collect();

        assert!(names.contains(&"Microsoft YaHei UI"), "{names:?}");
        assert!(names.contains(&"PingFang SC"), "{names:?}");
        assert!(names.contains(&"Noto Sans CJK SC"), "{names:?}");
        assert!(names.iter().any(|name| name.contains("Segoe UI")));
        assert_eq!(stack.version(), 1);
    }

    #[test]
    fn font_stack_version_bumps_only_on_change() {
        let mut stack = FontStack::new(["A", "B"]);
        assert_eq!(stack.version(), 1);

        assert_eq!(
            stack.set_families(["A", "B"]),
            1,
            "same content keeps version"
        );
        assert_eq!(stack.set_families(["A", "C"]), 2);
        assert_eq!(stack.families().collect::<Vec<_>>(), vec!["A", "C"]);
    }

    #[test]
    fn text_content_equality_is_text_and_style() {
        let a = TextContent::new("hi", TextStylePatch::new(px(12.0)));
        let b = TextContent::new("hi", TextStylePatch::new(px(12.0)));
        let c = TextContent::new("hi", TextStylePatch::new(px(13.0)));

        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn text_content_runs_are_ordered_and_normalized() {
        use super::TextRun;

        let base = TextContent::new("a界b", TextStylePatch::new(px(16.0)));
        assert!(base.runs().is_empty(), "默认无 runs");

        let red = TextStylePatch::new(px(16.0)).with_color(Color::WHITE);
        let content = base.with_runs([
            TextRun::new(0..1, red.clone()),
            TextRun::new(1..2, red.clone()),
            TextRun::new(4..6, red.clone()),
        ]);
        let runs = content.runs();
        assert_eq!(runs.len(), 2, "非边界空区间被归一化丢弃：{runs:?}");
        assert_eq!(runs[0].range, 0..1);
        assert_eq!(runs[1].range, 4..5, "越界端点夹到文本长度");
        assert_eq!(runs[0].style, red);
        assert_eq!(
            content.normalized_runs(),
            2,
            "构造期被改动/丢弃的 run 数必须可观测（`InvalidTextRun` 诊断来源）"
        );
        assert_eq!(content.clone(), content, "runs 参与 TextContent 相等性");
        assert_ne!(
            content,
            TextContent::new("a界b", TextStylePatch::new(px(16.0))),
            "有/无 runs 必须可区分"
        );
    }

    #[test]
    fn text_content_clips_runs_to_the_new_text() {
        use super::TextRun;

        let mut content = TextContent::new("abcdef", TextStylePatch::new(px(16.0))).with_runs([
            TextRun::new(0..2, TextStylePatch::new(px(16.0)).with_weight(700)),
            TextRun::new(2..6, TextStylePatch::new(px(16.0)).with_weight(800)),
        ]);
        content.text = smol_str::SmolStr::new_static("abc");
        let altered = content.clip_runs_to_text();
        assert_eq!(altered, 1, "第二个 run 被裁剪");
        assert_eq!(content.runs().len(), 2);
        assert_eq!(content.runs()[1].range, 2..3, "越界端点按新文本内收");
        assert_eq!(content.clip_runs_to_text(), 0);
        assert_eq!(content.runs()[1].range, 2..3);
    }

    #[test]
    fn text_decoration_helpers_resolve_color_and_visibility() {
        let underline = super::TextDecoration {
            color: None,
            thickness: px(1.5),
        };
        assert_eq!(underline.thickness, px(1.5));
        assert!(underline.color.is_none());
        assert!(underline.is_visible());
        let colored = super::TextDecoration {
            color: Some(Color::WHITE),
            thickness: px(1.5),
        };
        assert_eq!(colored.color, Some(Color::WHITE));
        assert!(
            !super::TextDecoration {
                color: None,
                thickness: px(0.0),
            }
            .is_visible()
        );
        assert!(
            !super::TextDecoration {
                color: None,
                thickness: px(f32::NAN),
            }
            .is_visible()
        );
    }

    #[test]
    fn text_decorations_carry_underline_and_strikethrough_together() {
        let style = TextStylePatch::new(px(16.0))
            .with_underline(px(1.0), None)
            .with_strikethrough(px(2.0), Some(Color::WHITE));
        let decorations = style.decorations();

        assert!(!decorations.is_empty());
        let underline = decorations.underline.expect("下划线必须存在");
        let strikethrough = decorations.strikethrough.expect("删除线必须存在");
        assert_eq!(underline.thickness, px(1.0));
        assert_eq!(underline.color, None);
        assert_eq!(strikethrough.thickness, px(2.0));
        assert_eq!(strikethrough.color, Some(Color::WHITE));
        assert!(TextStylePatch::new(px(16.0)).decorations().is_empty());
    }

    #[test]
    fn text_decoration_lives_in_extras() {
        let plain = TextStylePatch::new(px(16.0));
        assert_eq!(plain.decorations(), super::TextDecorations::default());
        assert_eq!(plain.background(), None);
        let decorated = plain.clone().with_underline(px(1.0), None);
        assert!(decorated.decorations().underline.is_some());
        assert_ne!(plain, decorated);
    }

    #[test]
    fn text_background_lives_in_extras() {
        let plain = TextStylePatch::new(px(16.0));
        let background = super::TextBackground {
            color: Color::WHITE,
            corner_radius: px(2.0),
            padding_x: px(2.0),
        };
        let highlighted = plain.clone().with_background(background);

        assert_eq!(highlighted.background(), Some(background));
        assert_eq!(plain.background(), None);
        assert_ne!(plain, highlighted);
    }

    #[test]
    fn text_background_visibility_rejects_transparent_and_bad_geometry() {
        let visible = super::TextBackground {
            color: Color::WHITE,
            corner_radius: px(2.0),
            padding_x: px(2.0),
        };
        assert!(visible.is_visible());
        for (label, background) in [
            (
                "透明色",
                super::TextBackground {
                    color: Color::TRANSPARENT,
                    ..visible
                },
            ),
            (
                "NaN 内边距",
                super::TextBackground {
                    padding_x: px(f32::NAN),
                    ..visible
                },
            ),
            (
                "负内边距",
                super::TextBackground {
                    padding_x: px(-1.0),
                    ..visible
                },
            ),
            (
                "NaN 圆角",
                super::TextBackground {
                    corner_radius: px(f32::NAN),
                    ..visible
                },
            ),
            (
                "负圆角",
                super::TextBackground {
                    corner_radius: px(-1.0),
                    ..visible
                },
            ),
        ] {
            assert!(!background.is_visible(), "{label}必须判为不可见");
        }
        let plain = TextStylePatch::new(px(16.0));
        assert_eq!(
            plain.clone().with_background(super::TextBackground {
                color: Color::TRANSPARENT,
                ..visible
            }),
            plain,
            "不可见背景必须归一化为 None（不得额外开 extras 或改变判据）"
        );
        assert_eq!(
            plain
                .clone()
                .with_background(visible)
                .with_background(super::TextBackground {
                    color: Color::TRANSPARENT,
                    ..visible
                }),
            plain,
            "后设置的不可见背景必须清空已有背景并回收空的 extras"
        );
        assert_eq!(plain.with_background(visible).background(), Some(visible));
    }

    #[test]
    fn text_payload_sizes_are_budgeted() {
        assert_eq!(size_of::<TextStylePatch>(), 72);
        assert_eq!(size_of::<ResolvedTextStyle>(), 72);
        assert_eq!(size_of::<TextContent>(), 128);
        assert_eq!(size_of::<InlineBoxSpec>(), 72);
        assert_eq!(size_of::<ShapedLine>(), 80);
        assert_eq!(size_of::<ShapedTextLine>(), 104);
        assert_eq!(size_of::<TextStyleExtras>(), 160);
    }

    #[test]
    fn shaped_empty_has_zero_size_and_no_lines() {
        let line = ShapedLine::empty(
            smol_str::SmolStr::new_static(""),
            3,
            2,
            1,
            DevicePixelRatio::ONE,
        );

        assert_eq!(line.size(), LogicalSize::ZERO);
        assert!(line.lines.is_empty());
        assert!(line.first_baseline.is_none());
        assert_eq!(line.glyph_runs().count(), 0);
        assert_eq!(line.atlas_generation, 3);
    }

    #[test]
    fn diagnostics_are_comparable_values() {
        let a = TextDiagnostic::InlineBoxOffBoundary { id: 7, index: 3 };
        let b = TextDiagnostic::InlineBoxOffBoundary { id: 7, index: 3 };
        let c = TextDiagnostic::InlineBoxOverflow {
            id: 7,
            width: px(10.0),
            available: px(4.0),
        };

        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(InlineAlign::default(), InlineAlign::Baseline);
    }

    #[test]
    fn text_style_hash_matches_for_equal_styles_and_differs_otherwise() {
        use std::hash::Hasher;

        let hash = |style: &TextStylePatch| {
            let mut hasher = ahash::AHasher::default();
            style.resolved().hash_into(&mut hasher);
            hasher.finish()
        };
        let a = TextStylePatch::new(px(16.0)).with_weight(700);
        let b = TextStylePatch::new(px(16.0)).with_weight(700);
        let c = TextStylePatch::new(px(16.0)).with_weight(400);

        assert_eq!(hash(&a), hash(&b));
        assert_ne!(hash(&a), hash(&c));

        let plain = TextStylePatch::new(px(16.0));
        let underline = plain.clone().with_underline(px(1.0), None);
        let strike = plain.clone().with_strikethrough(px(1.0), None);
        let both = plain
            .clone()
            .with_underline(px(1.0), None)
            .with_strikethrough(px(1.0), None);
        let colored_line = plain.clone().with_underline(px(1.0), Some(Color::WHITE));
        let thicker_line = plain.clone().with_underline(px(2.0), None);
        let highlighted = plain.clone().with_background(super::TextBackground {
            color: Color::WHITE,
            corner_radius: px(2.0),
            padding_x: px(2.0),
        });
        let other_radius = plain.clone().with_background(super::TextBackground {
            color: Color::WHITE,
            corner_radius: px(4.0),
            padding_x: px(2.0),
        });
        let other_padding = plain.clone().with_background(super::TextBackground {
            color: Color::WHITE,
            corner_radius: px(2.0),
            padding_x: px(4.0),
        });
        let other_fill = plain.clone().with_background(super::TextBackground {
            color: Color::BLACK,
            corner_radius: px(2.0),
            padding_x: px(2.0),
        });
        let same_highlight = plain.clone().with_background(super::TextBackground {
            color: Color::WHITE,
            corner_radius: px(2.0),
            padding_x: px(2.0),
        });
        let plain_hash = hash(&plain);
        let underline_hash = hash(&underline);
        let highlighted_hash = hash(&highlighted);
        for (name, baseline, style) in [
            ("underline", plain_hash, &underline),
            ("strike", plain_hash, &strike),
            ("both", plain_hash, &both),
            ("line color", underline_hash, &colored_line),
            ("line thickness", underline_hash, &thicker_line),
            ("background", plain_hash, &highlighted),
            ("corner radius", highlighted_hash, &other_radius),
            ("padding", highlighted_hash, &other_padding),
            ("background fill", highlighted_hash, &other_fill),
        ] {
            assert_ne!(baseline, hash(style), "{name} 必须参与样式哈希");
        }
        assert_ne!(hash(&underline), hash(&both), "加一条线必须换哈希");
        assert_ne!(hash(&underline), hash(&strike), "线的种类必须换哈希");
        assert_eq!(hash(&highlighted), hash(&same_highlight));
    }
}

use std::sync::Arc;

use crate::{
    animation::{Easing, RepeatMode, TransitionCurve},
    color::Color,
    math::{LogicalPoint, LogicalPx, Vec2, px},
    reactive::{ReactiveRuntime, Signal},
    style::{
        AmbientSpotlight, CanvasBackdrop, FocusRingStyle, FontFamilyRole, GradientKind,
        GradientStyle, ProgressiveFrost, ShadowStyle, VisualStyle,
    },
    text::shaper::TextStyle,
    tooltip::TooltipStyle,
};

pub const SHELL_BAR_BACKDROP_BLUR_PX: f32 = 16.0;
pub const PANEL_BACKDROP_BLUR_PX: f32 = 20.0;
pub const FLOATING_BACKDROP_BLUR_PX: f32 = 32.0;
pub const MODAL_BACKDROP_BLUR_PX: f32 = 36.0;
pub const FROST_EDGE_HEIGHT_PX: f32 = 160.0;
pub const BACKDROP_QUANTIZE_SECS: i64 = 15;

#[allow(clippy::manual_clamp)]
pub(crate) fn clamp_f32(v: f32, lo: f32, hi: f32) -> f32 {
    v.max(lo).min(hi)
}
#[allow(clippy::manual_clamp)]
pub(crate) fn clamp_f64(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}
pub(crate) fn clamp01(v: f32) -> f32 {
    clamp_f32(v, 0.0, 1.0)
}

macro_rules! pub_struct {
    ($name:ident { $($f:ident : $t:ty),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct $name { $(pub $f: $t),* }
    };
}

macro_rules! default_tokens {
    ($name:ident { $($f:ident : $t:ty = $v:expr),* $(,)? }) => {
        pub_struct!($name { $($f: $t),* });
        impl Default for $name { fn default() -> Self { Self { $($f: $v),* } } }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MarketColorScheme {
    #[default]
    International,
    Asia,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ControlSize {
    Xs,
    #[default]
    Sm,
    Md,
}

impl ControlSize {
    pub const fn height(self) -> LogicalPx {
        match self {
            Self::Xs => px(24.0),
            Self::Sm => px(28.0),
            Self::Md => px(32.0),
        }
    }
    pub const fn pad_x(self) -> LogicalPx {
        match self {
            Self::Xs => px(8.0),
            Self::Sm | Self::Md => px(12.0),
        }
    }
    pub const fn text_role(self) -> TextRole {
        match self {
            Self::Xs => TextRole::CompactLabel,
            Self::Sm | Self::Md => TextRole::ControlLabel,
        }
    }
    pub const fn icon_size(self) -> IconSize {
        match self {
            Self::Xs => IconSize::Xs,
            Self::Sm | Self::Md => IconSize::Sm,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IconSize {
    Xs,
    #[default]
    Sm,
    Md,
    Lg,
}

impl IconSize {
    pub const fn px(self) -> LogicalPx {
        match self {
            Self::Xs => px(12.0),
            Self::Sm => px(16.0),
            Self::Md => px(20.0),
            Self::Lg => px(24.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceRole {
    Canvas = 0,
    ShellBar = 1,
    GlassPanel = 2,
    SectionCard = 3,
    InputWell = 4,
    Control = 5,
    FlatRow = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OverlaySurfaceRole {
    GlassFloating = 0,
    GlassModal = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextRole {
    DisplayKpi,
    ModalTitle,
    SectionTitle,
    PanelTitle,
    Body,
    ControlLabel,
    CompactLabel,
    Numeric,
    NumericCompact,
    Meta,
    Code,
}

default_tokens!(RadiusTokens {
    none: LogicalPx = px(0.0),
    xs: LogicalPx = px(2.0),
    sm: LogicalPx = px(4.0),
    md: LogicalPx = px(8.0),
    lg: LogicalPx = px(12.0),
    pill: LogicalPx = px(999.0),
});

default_tokens!(SpacingTokens {
    zero: LogicalPx = px(0.0),
    xxs: LogicalPx = px(2.0),
    xs: LogicalPx = px(4.0),
    sm: LogicalPx = px(8.0),
    md: LogicalPx = px(12.0),
    lg: LogicalPx = px(16.0),
    xl: LogicalPx = px(20.0),
    xxl: LogicalPx = px(24.0),
    xxxl: LogicalPx = px(32.0),
});

default_tokens!(ChromeHeights {
    status_bar: LogicalPx = px(24.0),
    pane_footer: LogicalPx = px(28.0),
    pane_header: LogicalPx = px(32.0),
    pane_toolbar: LogicalPx = px(32.0),
    titlebar: LogicalPx = px(36.0),
    modal_header: LogicalPx = px(44.0),
    modal_footer: LogicalPx = px(48.0),
    row_height: LogicalPx = px(28.0),
    compact_row_height: LogicalPx = px(24.0),
    control_xs: LogicalPx = px(24.0),
    control_sm: LogicalPx = px(28.0),
    control_md: LogicalPx = px(32.0),
});

default_tokens!(ControlGeometryTokens {
    check_size: LogicalPx = px(16.0),
    check_size_xs: LogicalPx = px(12.0),
    switch_width: LogicalPx = px(32.0),
    switch_width_xs: LogicalPx = px(28.0),
    switch_height: LogicalPx = px(16.0),
    switch_thumb: LogicalPx = px(12.0),
    switch_inset: LogicalPx = px(2.0),
});

const fn timed(duration_s: f64, easing: Easing) -> TransitionCurve {
    TransitionCurve::Timed {
        duration_s,
        easing,
        repeat: RepeatMode::Once,
    }
}

default_tokens!(MotionTokens {
    overlay_curve: TransitionCurve = timed(0.15, Easing::EaseOut),
    overlay_exit_curve: TransitionCurve = timed(0.11, Easing::EaseIn),
    spinner_period_s: f64 = 0.9,
    hover_duration_s: f64 = 0.11,
    press_duration_s: f64 = 0.07,
    press_scale: f32 = 0.98,
    overlay_scale_from: f32 = 0.97,
    overlay_enter_offset_px: f32 = 4.0,
    overlay_exit_offset_px: f32 = 3.0,
});

default_tokens!(ChartGlowTokens {
    candle_width: f32 = 4.0,
    candle_alpha: f32 = 0.15,
    line_width: f32 = 4.5,
    line_alpha: f32 = 0.25,
    depth_width: f32 = 4.0,
    depth_alpha: f32 = 0.28,
    beacon_width: f32 = 6.0,
    beacon_alpha: f32 = 0.32,
    active_inner_sigma: f32 = 2.6,
    active_outer_sigma: f32 = 10.5,
    active_inner_alpha: f32 = 0.22,
    active_outer_alpha: f32 = 0.11,
    active_tip_inner_sigma: f32 = 3.2,
    active_tip_outer_sigma: f32 = 12.0,
    active_tip_inner_alpha: f32 = 0.34,
    active_tip_outer_alpha: f32 = 0.14,
    active_pulse_spread_boost: f32 = 0.35,
    active_pulse_alpha_boost: f32 = 0.58,
});

pub_struct!(FollowGroupPalette {
    foreground: Color,
    background: Color,
    border: Color,
    dot: Color,
});

pub_struct!(MapScalePalette {
    ocean: Color,
    land: Color,
    border: Color,
    road: Color,
    road_minor: Color,
    country_label: Color,
    city_label: Color,
    water_label: Color,
    vessel_highlight_base: Color,
});

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircadianPreset {
    pub spot_color: Color,
    pub core_intensity: f32,
    pub glow_intensity: f32,
    pub falloff_power: f32,
    pub top_tint: Color,
    pub bottom_bounce_luma: f32,
    pub top_rim: f32,
    pub bottom_rim: f32,
}

const SPOT_GAIN: f32 = 1.8;
const TOP_TINT_GAIN: f32 = 0.14;
const TOP_DIFFUSION: f32 = 0.70;
const TOP_RIM_BASE: f32 = 0.1;
const BOTTOM_RIM_BASE: f32 = 0.1;
const BOTTOM_BOUNCE_BASE: f32 = 0.08;
const BOTTOM_ARCH: f32 = 0.54;
const RIM_WIDTH_PX: f32 = 12.0;
const FROST_GRAIN: f32 = 0.01;
const TRANSITION_WINDOW_MIN: f32 = 30.0;
const HALF_WINDOW_MIN: f32 = 15.0;
const DAY_START_MIN: f32 = 9.0 * 60.0;
const EVENING_START_MIN: f32 = 18.0 * 60.0;
const MINUTES_PER_DAY: f32 = 24.0 * 60.0;

pub(crate) const fn circadian_preset(
    spot_hex: u32,
    base_core: f32,
    base_glow: f32,
    falloff_power: f32,
    tint_rgb: [u8; 3],
    tint_alpha_u8: u8,
) -> CircadianPreset {
    let energy = base_glow / 0.17;
    let night_scale = 0.78 + 0.22 * energy;
    CircadianPreset {
        spot_color: Color::hex(spot_hex),
        core_intensity: base_core * SPOT_GAIN,
        glow_intensity: base_glow * SPOT_GAIN,
        falloff_power,
        top_tint: Color::rgb8(tint_rgb[0], tint_rgb[1], tint_rgb[2])
            .with_opacity((tint_alpha_u8 as f32 / 255.0) * TOP_TINT_GAIN),
        bottom_bounce_luma: BOTTOM_BOUNCE_BASE * night_scale,
        top_rim: TOP_RIM_BASE * (0.72 + 0.28 * energy),
        bottom_rim: BOTTOM_RIM_BASE * night_scale,
    }
}

pub const DAY_GLACIER_BLUE: CircadianPreset =
    circadian_preset(0x4ABFFE, 0.21, 0.17, 1.25, [200, 228, 255], 16);

pub const EVENING_WARM_AMBER: CircadianPreset =
    circadian_preset(0xFE983B, 0.19, 0.16, 1.25, [255, 214, 176], 15);

pub const NIGHT_MIDNIGHT_INDIGO: CircadianPreset =
    circadian_preset(0x6278E7, 0.11, 0.095, 1.35, [176, 188, 236], 11);

default_tokens!(CircadianTokens {
    day: CircadianPreset = DAY_GLACIER_BLUE,
    evening: CircadianPreset = EVENING_WARM_AMBER,
    night: CircadianPreset = NIGHT_MIDNIGHT_INDIGO,
    frost_edge_height: LogicalPx = px(FROST_EDGE_HEIGHT_PX),
    quantize_secs: i64 = BACKDROP_QUANTIZE_SECS,
});

fn smoothstep01(u: f32) -> f32 {
    let t = u.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp_f32(a: f32, b: f32, s: f32) -> f32 {
    a + (b - a) * s
}

pub(crate) fn blend_presets(a: CircadianPreset, b: CircadianPreset, u: f32) -> CircadianPreset {
    if u <= 0.0 {
        return a;
    }
    if u >= 1.0 {
        return b;
    }
    let s = smoothstep01(u);
    CircadianPreset {
        spot_color: a.spot_color.lerp(b.spot_color, s),
        core_intensity: lerp_f32(a.core_intensity, b.core_intensity, s),
        glow_intensity: lerp_f32(a.glow_intensity, b.glow_intensity, s),
        falloff_power: lerp_f32(a.falloff_power, b.falloff_power, s),
        top_tint: a.top_tint.lerp(b.top_tint, s),
        bottom_bounce_luma: lerp_f32(a.bottom_bounce_luma, b.bottom_bounce_luma, s),
        top_rim: lerp_f32(a.top_rim, b.top_rim, s),
        bottom_rim: lerp_f32(a.bottom_rim, b.bottom_rim, s),
    }
}

const fn w(a: f32) -> Color {
    Color::WHITE.with_opacity(a)
}
const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::rgb8(r, g, b).with_opacity(a)
}
const fn sh(oy: f32, blur: f32, spread: f32, a: f32) -> ShadowStyle {
    ShadowStyle {
        offset: LogicalPoint::new(px(0.0), px(oy)),
        blur: px(blur),
        spread: px(spread),
        color: Color::BLACK.with_opacity(a),
    }
}
const fn h(rgb: u32) -> Color {
    Color::hex(rgb)
}
const fn fg_entry(rgb: u32) -> FollowGroupPalette {
    let c = h(rgb);
    FollowGroupPalette {
        foreground: c,
        background: c.with_opacity(0.06),
        border: c.with_opacity(0.34),
        dot: c,
    }
}

macro_rules! define_palette {
    (|$up:ident, $down:ident, $succ:ident, $warn:ident, $danger:ident, $info:ident, $accent:ident| { $($f:ident : $t:ty = $v:expr),* $(,)? }) => {
        pub_struct!(TerminalPalette { $($f: $t),* });
        impl TerminalPalette {
            pub fn resolve(market: MarketColorScheme) -> Self {
                let ($succ, $danger) = (h(0x3CCB8C), h(0xEF6E78));
                let ($up, $down) = match market {
                    MarketColorScheme::International => ($succ, $danger),
                    MarketColorScheme::Asia => ($danger, $succ),
                };
                let ($accent, $warn, $info) = (h(0xDDD6C7), h(0xE5A84B), h(0x7DA5D8));
                Self { $($f: $v),* }
            }
        }
    };
}

define_palette! { |up, down, success, warning, danger, info, accent| {
    canvas: Color = h(0x16161A),
    canvas_ambient: Color = h(0x23222A),
    shell_bar: Color = rgba(24, 24, 29, 0.78),
    glass_panel: Color = rgba(32, 32, 39, 0.86),
    section_card: Color = w(0.025),
    input_well: Color = h(0x1A1A20),
    control: Color = h(0x363540),
    control_hover: Color = h(0x42414E),
    control_press: Color = h(0x2D2C36),
    control_subtle: Color = h(0x2A2931),
    glass_floating: Color = rgba(30, 30, 37, 0.94),
    glass_modal: Color = rgba(28, 28, 35, 0.96),
    scrim: Color = rgba(8, 8, 11, 0.64),
    border_subtle: Color = w(0.06),
    border_panel: Color = w(0.07),
    border_default: Color = w(0.10),
    border_glass_rim: Color = w(0.12),
    border_glass_rim_strong: Color = w(0.15),
    hover_veil: Color = w(0.025),
    active_veil: Color = Color::srgb(0.0, 0.0, 0.0, 0.16),
    divider: Color = w(0.06),
    grid_line: Color = w(0.04),
    text_primary: Color = h(0xEDEBE6),
    text_secondary: Color = h(0xA9A7A3),
    text_muted: Color = h(0x858380),
    text_dim: Color = h(0x575554),
    accent: Color = accent,
    accent_hover: Color = h(0xEAE4D8),
    accent_press: Color = h(0xC4BCB0),
    accent_soft: Color = accent.with_opacity(0.08),
    accent_border: Color = accent.with_opacity(0.34),
    on_accent: Color = h(0x151311),
    focus_ring: Color = accent.with_opacity(0.68),
    success: Color = success,
    success_soft: Color = success.with_opacity(0.08),
    success_border: Color = success.with_opacity(0.32),
    warning: Color = warning,
    warning_soft: Color = warning.with_opacity(0.08),
    warning_border: Color = warning.with_opacity(0.32),
    danger: Color = danger,
    danger_soft: Color = danger.with_opacity(0.08),
    danger_border: Color = danger.with_opacity(0.32),
    info: Color = info,
    info_soft: Color = info.with_opacity(0.08),
    info_border: Color = info.with_opacity(0.32),
    market_up: Color = up,
    market_up_soft: Color = up.with_opacity(0.08),
    market_up_border: Color = up.with_opacity(0.32),
    market_down: Color = down,
    market_down_soft: Color = down.with_opacity(0.08),
    market_down_border: Color = down.with_opacity(0.32),
    follow_groups: [FollowGroupPalette; 9] = [
        fg_entry(0x66D2FF),
        fg_entry(0x56E0AA),
        fg_entry(0xFCD052),
        fg_entry(0xFF9FB0),
        fg_entry(0xCAB6FF),
        fg_entry(0xFFAC66),
        fg_entry(0x4EE2CF),
        fg_entry(0xF5A3FF),
        fg_entry(0xDDD6C7),
    ],
    chart_series: [Color; 6] = [h(0xE5A84B), h(0x7DA5D8), h(0xB29AF0), h(0x5CC2B6), h(0xE57A9E), h(0xA8A6A1)],
    sentiment_scale: [Color; 5] = [danger, h(0xE58E5C), warning, h(0x74C69D), success],
    severity_scale: [Color; 4] = [info, warning, h(0xE5805B), danger],
    map_palette: MapScalePalette = MapScalePalette {
        ocean: h(0x0B1320),
        land: h(0x1D2430),
        border: h(0x4E607A),
        road: h(0x323D4E),
        road_minor: h(0x283242),
        country_label: Color::srgb(0.88, 0.91, 0.96, 0.78),
        city_label: Color::srgb(0.74, 0.79, 0.86, 0.86),
        water_label: Color::srgb(0.49, 0.63, 0.80, 0.72),
        vessel_highlight_base: info,
    },
    chart_canvas: Color = h(0x101216),
    media_badge_bg: Color = rgba(16, 18, 22, 0.82),
    media_badge_border: Color = w(0.14),
    shadow_floating: ShadowStyle = sh(10.0, 24.0, -2.0, 0.62),
    shadow_modal: ShadowStyle = sh(16.0, 36.0, -4.0, 0.74),
    shadow_tooltip: ShadowStyle = sh(4.0, 12.0, -2.0, 0.48),
    glow: ChartGlowTokens = ChartGlowTokens::default(),
}}

pub fn blend_over(fg: Color, bg: Color) -> Color {
    let (f, b) = (fg.to_premul_linear(), bg.to_premul_linear());
    let (fa, ba) = (clamp01(f[3]), clamp01(b[3]));
    let inv = 1.0 - fa;
    let out_a = clamp01(fa + ba * inv);
    if out_a <= 1e-6 {
        return Color::TRANSPARENT;
    }
    Color::from_linear(
        clamp01((f[0] + b[0] * inv) / out_a),
        clamp01((f[1] + b[1] * inv) / out_a),
        clamp01((f[2] + b[2] * inv) / out_a),
        out_a,
    )
}

pub fn relative_luminance(color: Color) -> f32 {
    let [r, g, b, a] = color.linear_rgba();
    if a <= 1e-6 {
        return 0.0;
    }
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn wcag_contrast_ratio(fg: Color, bg: Color) -> f32 {
    let eff = if !fg.alpha().is_finite() || fg.alpha() < 0.999 {
        blend_over(fg, bg)
    } else {
        fg
    };
    let (l1, l2) = (relative_luminance(eff), relative_luminance(bg));
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ThemeConfig {
    pub market_scheme: MarketColorScheme,
    pub reduce_motion: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub config: ThemeConfig,
    pub palette: TerminalPalette,
    pub radius: RadiusTokens,
    pub spacing: SpacingTokens,
    pub chrome: ChromeHeights,
    pub control_geom: ControlGeometryTokens,
    pub motion: MotionTokens,
    pub circadian: CircadianTokens,
    surfaces: [Arc<VisualStyle>; 7],
    overlay_surfaces: [Arc<VisualStyle>; 2],
}

fn build_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 7] {
    let grad = |kind, start, end| GradientStyle { kind, start, end };
    let v = || VisualStyle::default();
    [
        Arc::new(v().with_background(p.canvas).with_gradient(grad(
            GradientKind::Radial,
            p.canvas_ambient,
            p.canvas,
        ))),
        Arc::new(
            v().with_backdrop_blur(px(SHELL_BAR_BACKDROP_BLUR_PX))
                .with_background(p.shell_bar)
                .with_border(px(1.0), p.border_subtle)
                .with_radius(r.none),
        ),
        Arc::new(
            v().with_backdrop_blur(px(PANEL_BACKDROP_BLUR_PX))
                .with_background(p.glass_panel)
                .with_border(px(1.0), p.border_panel)
                .with_radius(r.md),
        ),
        Arc::new(
            v().with_background(p.section_card)
                .with_border(px(1.0), p.border_subtle)
                .with_radius(r.md),
        ),
        Arc::new(
            v().with_background(p.input_well)
                .with_border(px(1.0), p.border_default)
                .with_radius(r.sm),
        ),
        Arc::new(
            v().with_background(p.control)
                .with_border(px(1.0), p.border_default)
                .with_radius(r.sm),
        ),
        Arc::new(v().with_radius(r.sm)),
    ]
}

fn build_overlay_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 2] {
    let v = || VisualStyle::default();
    [
        Arc::new(
            v().with_backdrop_blur(px(FLOATING_BACKDROP_BLUR_PX))
                .with_background(p.glass_floating)
                .with_border(px(1.0), p.border_glass_rim)
                .with_radius(r.md)
                .with_shadow(p.shadow_floating),
        ),
        Arc::new(
            v().with_backdrop_blur(px(MODAL_BACKDROP_BLUR_PX))
                .with_background(p.glass_modal)
                .with_border(px(1.0), p.border_glass_rim_strong)
                .with_radius(r.lg)
                .with_shadow(p.shadow_modal),
        ),
    ]
}

impl Theme {
    pub fn from_config(config: ThemeConfig) -> Arc<Self> {
        let (palette, radius) = (
            TerminalPalette::resolve(config.market_scheme),
            RadiusTokens::default(),
        );
        let surfaces = build_surfaces(&palette, &radius);
        let overlay_surfaces = build_overlay_surfaces(&palette, &radius);
        Arc::new(Self {
            config,
            palette,
            radius,
            spacing: SpacingTokens::default(),
            chrome: ChromeHeights::default(),
            control_geom: ControlGeometryTokens::default(),
            motion: MotionTokens::default(),
            circadian: CircadianTokens::default(),
            surfaces,
            overlay_surfaces,
        })
    }
    pub fn dark() -> Arc<Self> {
        Self::from_config(ThemeConfig::default())
    }
    pub fn focus_ring(&self) -> FocusRingStyle {
        FocusRingStyle {
            width: px(2.0),
            offset: px(2.0),
            color: self.palette.focus_ring,
        }
    }
    pub fn tooltip_style(&self) -> TooltipStyle {
        let p = self.palette;
        TooltipStyle {
            background: p.glass_floating,
            border_color: p.border_glass_rim,
            text_color: p.text_primary,
            corner_radius: self.radius.sm,
            font_size: px(11.0),
            shadow: p.shadow_tooltip,
            backdrop_blur: px(FLOATING_BACKDROP_BLUR_PX),
        }
    }
    pub(crate) fn surface_visual_arc(&self, role: SurfaceRole) -> Arc<VisualStyle> {
        Arc::clone(&self.surfaces[role as usize])
    }
    pub fn surface_visual(&self, role: SurfaceRole) -> VisualStyle {
        (*self.surfaces[role as usize]).clone()
    }
    pub(crate) fn overlay_surface_visual_arc(&self, role: OverlaySurfaceRole) -> Arc<VisualStyle> {
        Arc::clone(&self.overlay_surfaces[role as usize])
    }
    pub(crate) fn overlay_surface_visual(&self, role: OverlaySurfaceRole) -> VisualStyle {
        (*self.overlay_surfaces[role as usize]).clone()
    }
    pub fn text_style(&self, role: TextRole, color: Color) -> TextStyle {
        const SPEC: [(f32, u16, f32, FontFamilyRole, bool); 11] = [
            (20.0, 600, 1.2, FontFamilyRole::Mono, true),
            (15.0, 600, 1.3, FontFamilyRole::Sans, false),
            (13.0, 600, 1.3, FontFamilyRole::Sans, false),
            (12.0, 600, 1.25, FontFamilyRole::Sans, false),
            (12.0, 400, 1.4, FontFamilyRole::Sans, false),
            (12.0, 500, 1.25, FontFamilyRole::Sans, false),
            (11.0, 500, 1.25, FontFamilyRole::Sans, false),
            (12.0, 400, 1.25, FontFamilyRole::Mono, true),
            (11.0, 400, 1.2, FontFamilyRole::Mono, true),
            (11.0, 400, 1.3, FontFamilyRole::Sans, false),
            (12.0, 400, 1.35, FontFamilyRole::Mono, true),
        ];
        let (sz, w, lh, family_role, tabular) = SPEC[role as usize];
        let mut ts = TextStyle::default()
            .with_size(px(sz))
            .with_weight(w)
            .with_color(color)
            .with_family_role(family_role);
        ts.line_height = lh;
        if tabular {
            ts = ts.tabular();
        }
        ts
    }
    pub fn circadian_backdrop(&self, minute_of_day: f32) -> CanvasBackdrop {
        let m = if minute_of_day.is_finite() {
            minute_of_day.rem_euclid(MINUTES_PER_DAY)
        } else {
            0.0
        };
        let c = self.circadian;
        let preset = if m >= MINUTES_PER_DAY - HALF_WINDOW_MIN {
            let u = (m - (MINUTES_PER_DAY - HALF_WINDOW_MIN)) / TRANSITION_WINDOW_MIN;
            blend_presets(c.evening, c.night, u)
        } else if m < HALF_WINDOW_MIN {
            let u = (m + HALF_WINDOW_MIN) / TRANSITION_WINDOW_MIN;
            blend_presets(c.evening, c.night, u)
        } else if m < DAY_START_MIN - HALF_WINDOW_MIN {
            c.night
        } else if m < DAY_START_MIN + HALF_WINDOW_MIN {
            let u = (m - (DAY_START_MIN - HALF_WINDOW_MIN)) / TRANSITION_WINDOW_MIN;
            blend_presets(c.night, c.day, u)
        } else if m < EVENING_START_MIN - HALF_WINDOW_MIN {
            c.day
        } else if m < EVENING_START_MIN + HALF_WINDOW_MIN {
            let u = (m - (EVENING_START_MIN - HALF_WINDOW_MIN)) / TRANSITION_WINDOW_MIN;
            blend_presets(c.day, c.evening, u)
        } else {
            c.evening
        };
        let spot_luma = relative_luminance(preset.spot_color).max(0.001);
        CanvasBackdrop {
            base: self.palette.canvas,
            spotlight: AmbientSpotlight {
                origin_norm: Vec2::new(0.5, 0.0),
                spread_norm: Vec2::new(1.46, 0.84),
                color: preset.spot_color,
                core_intensity: preset.core_intensity,
                glow_intensity: preset.glow_intensity,
                falloff_power: preset.falloff_power,
            },
            frost: ProgressiveFrost {
                top_height: c.frost_edge_height,
                bottom_height: c.frost_edge_height,
                top_tint: preset.top_tint,
                top_diffusion: TOP_DIFFUSION,
                bottom_bounce: preset.spot_color,
                bottom_bounce_intensity: preset.bottom_bounce_luma / spot_luma,
                bottom_arch: BOTTOM_ARCH,
                top_rim: preset.top_rim,
                bottom_rim: preset.bottom_rim,
                rim_width: px(RIM_WIDTH_PX),
                grain: FROST_GRAIN,
            },
        }
    }
    pub fn market_color(&self, positive: bool) -> Color {
        if positive {
            self.palette.market_up
        } else {
            self.palette.market_down
        }
    }
    pub fn series_color(&self, index: usize) -> Color {
        self.palette.chart_series[index % self.palette.chart_series.len()]
    }
}

#[derive(Clone, Copy)]
pub struct ThemeSignal {
    signal: Signal<Arc<Theme>>,
}

impl ThemeSignal {
    pub fn new(rt: &mut ReactiveRuntime, config: ThemeConfig) -> Self {
        Self {
            signal: rt.create_signal(Theme::from_config(config)),
        }
    }
    pub fn get(self, rt: &mut ReactiveRuntime) -> Arc<Theme> {
        rt.read(self.signal).cloned().unwrap_or_else(Theme::dark)
    }
    pub fn get_untracked(self, rt: &ReactiveRuntime) -> Arc<Theme> {
        rt.read_untracked(self.signal)
            .cloned()
            .unwrap_or_else(Theme::dark)
    }
    pub fn set_config(self, rt: &mut ReactiveRuntime, config: ThemeConfig) {
        rt.write(self.signal, Theme::from_config(config));
    }
    pub fn toggle_market_scheme(self, rt: &mut ReactiveRuntime) {
        let mut cfg = self.get_untracked(rt).config;
        cfg.market_scheme = match cfg.market_scheme {
            MarketColorScheme::International => MarketColorScheme::Asia,
            MarketColorScheme::Asia => MarketColorScheme::International,
        };
        self.set_config(rt, cfg);
    }
}

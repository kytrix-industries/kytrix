use std::sync::Arc;

use ui_core::{
    animation::{Easing, RepeatMode, TransitionCurve},
    color::Color,
    math::{LogicalPoint, LogicalPx, px},
    reactive::{ReactiveRuntime, Signal},
    style::{FocusRingStyle, GradientKind, GradientStyle, RimLightStyle, ShadowStyle, VisualStyle},
    text::shaper::TextStyle,
};

pub const PANEL_BACKDROP_BLUR_PX: f32 = 14.0;
pub const OVERLAY_BACKDROP_BLUR_PX: f32 = 20.0;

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
pub enum Density {
    Compact,
    #[default]
    Balanced,
    Comfortable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ControlSize {
    Xs,
    #[default]
    Sm,
    Md,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceRole {
    Canvas = 0,
    GlassPanel = 1,
    GlassOverlay = 2,
    Content = 3,
    Control = 4,
    FlatRow = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextRole {
    Kpi,
    Heading,
    PanelTitle,
    Body,
    Numeric,
    Label,
    Meta,
    Micro,
    Code,
}

default_tokens!(RadiusTokens {
    none: LogicalPx = px(0.0),
    micro: LogicalPx = px(2.0),
    control: LogicalPx = px(3.0),
    panel: LogicalPx = px(4.0),
    overlay: LogicalPx = px(5.0),
    pill: LogicalPx = px(999.0),
});

default_tokens!(SpacingTokens {
    xxs: LogicalPx = px(2.0),
    xs: LogicalPx = px(4.0),
    sm: LogicalPx = px(6.0),
    md: LogicalPx = px(8.0),
    lg: LogicalPx = px(12.0),
    xl: LogicalPx = px(16.0),
    xxl: LogicalPx = px(24.0),
});

pub_struct!(DensityMetrics {
    row_height: LogicalPx,
    control_xs: LogicalPx,
    control_sm: LogicalPx,
    control_md: LogicalPx,
    panel_padding: LogicalPx,
    panel_gap: LogicalPx,
    header_height: LogicalPx,
    data_font_size: LogicalPx,
});

impl DensityMetrics {
    pub const fn for_density(d: Density) -> Self {
        const T: [[f32; 8]; 3] = [
            [22.0, 20.0, 24.0, 28.0, 8.0, 6.0, 28.0, 11.5],
            [26.0, 22.0, 26.0, 30.0, 10.0, 8.0, 30.0, 12.0],
            [30.0, 24.0, 28.0, 34.0, 12.0, 10.0, 34.0, 12.5],
        ];
        let m = T[d as usize];
        Self {
            row_height: px(m[0]),
            control_xs: px(m[1]),
            control_sm: px(m[2]),
            control_md: px(m[3]),
            panel_padding: px(m[4]),
            panel_gap: px(m[5]),
            header_height: px(m[6]),
            data_font_size: px(m[7]),
        }
    }
    pub const fn control_height(self, s: ControlSize) -> LogicalPx {
        [self.control_xs, self.control_sm, self.control_md][s as usize]
    }
    pub const fn control_pad_x(self, s: ControlSize) -> LogicalPx {
        [px(7.0), px(10.0), px(12.0)][s as usize]
    }
    pub const fn control_font_size(self, s: ControlSize) -> LogicalPx {
        [px(11.0), self.data_font_size, px(12.5)][s as usize]
    }
}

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
    rim_boost_hover: f32 = 1.30,
    rim_boost_press: f32 = 0.82,
});

default_tokens!(ChartGlowTokens {
    candle_width: f32 = 4.0,
    candle_alpha: f32 = 0.15,
    active_candle_width: f32 = 8.5,
    active_candle_alpha: f32 = 0.32,
    line_width: f32 = 4.5,
    line_alpha: f32 = 0.25,
    depth_width: f32 = 4.0,
    depth_alpha: f32 = 0.28,
    beacon_width: f32 = 6.0,
    beacon_alpha: f32 = 0.32,
});

const fn w(a: f32) -> Color {
    Color::srgb(1.0, 1.0, 1.0, a)
}
const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color::srgb(r / 255.0, g / 255.0, b / 255.0, a)
}
const fn sh(oy: f32, blur: f32, spread: f32, a: f32) -> ShadowStyle {
    ShadowStyle {
        offset: LogicalPoint::new(px(0.0), px(oy)),
        blur: px(blur),
        spread: px(spread),
        color: Color::srgb(0.0, 0.0, 0.0, a),
    }
}
fn h(rgb: u32) -> Color {
    Color::hex(rgb)
}

macro_rules! define_palette {
    (|$up:ident, $down:ident, $red:ident, $accent:ident, $warn:ident, $info:ident| { $($f:ident : $t:ty = $v:expr),* $(,)? }) => {
        pub_struct!(TerminalPalette { $($f: $t),* });
        impl TerminalPalette {
            pub fn resolve(market: MarketColorScheme) -> Self {
                let (green, $red) = (h(0x46C98E), h(0xEF6E78));
                let ($up, $down) = match market {
                    MarketColorScheme::International => (green, $red),
                    MarketColorScheme::Asia => ($red, green),
                };
                let ($accent, $warn, $info) = (h(0xDDD6C7), h(0xE5A84B), h(0x7DA5D8));
                Self { $($f: $v),* }
            }
        }
    };
}

define_palette! { |up, down, red, accent, warning, info| {
    canvas: Color = h(0x18181C),
    canvas_ambient: Color = h(0x23222A),
    titlebar: Color = h(0x1E1D23),
    glass_panel: Color = rgba(45.0, 44.0, 51.0, 0.88),
    glass_panel_top: Color = rgba(50.0, 49.0, 56.0, 0.88),
    glass_panel_bottom: Color = rgba(41.0, 40.0, 46.0, 0.88),
    glass_overlay: Color = rgba(36.0, 36.0, 42.0, 0.92),
    glass_overlay_top: Color = rgba(40.0, 40.0, 47.0, 0.92),
    glass_overlay_bottom: Color = rgba(31.0, 31.0, 37.0, 0.92),
    content: Color = h(0x212026),
    content_border: Color = w(0.016),
    control: Color = h(0x3F3E49),
    control_top: Color = h(0x474652),
    control_bottom: Color = h(0x373640),
    control_subtle: Color = h(0x2A2931),
    hover_veil: Color = w(0.025),
    active_veil: Color = Color::srgb(0.0, 0.0, 0.0, 0.16),
    divider: Color = w(0.018),
    scrim: Color = Color::srgb(0.0, 0.0, 0.0, 0.56),
    text_primary: Color = h(0xEDEBE6),
    text_secondary: Color = h(0xA9A7A3),
    text_muted: Color = h(0x858380),
    text_dim: Color = h(0x575554),
    accent: Color = accent,
    accent_top: Color = h(0xE8E2D6),
    accent_bottom: Color = h(0xC8C0B0),
    accent_hover: Color = h(0xEAE4D8),
    accent_press: Color = h(0xC4BCB0),
    accent_soft: Color = accent.with_opacity(0.055),
    accent_border: Color = accent.with_opacity(0.34),
    accent_cta_border: Color = w(0.24),
    on_accent: Color = h(0x151311),
    focus_ring: Color = accent.with_opacity(0.68),
    market_up: Color = up,
    market_up_soft: Color = up.with_opacity(0.06),
    market_up_border: Color = up.with_opacity(0.32),
    market_down: Color = down,
    market_down_soft: Color = down.with_opacity(0.06),
    market_down_border: Color = down.with_opacity(0.32),
    warning: Color = warning,
    warning_soft: Color = warning.with_opacity(0.055),
    danger: Color = red,
    danger_soft: Color = red.with_opacity(0.06),
    info: Color = info,
    info_soft: Color = info.with_opacity(0.065),
    chart_series: [Color; 6] = [h(0xE5A84B), h(0x7DA5D8), h(0xB29AF0), h(0x5CC2B6), h(0xE57A9E), h(0xA8A6A1)],
    grid_line: Color = w(0.012),
    panel_rim: RimLightStyle = RimLightStyle::new(w(0.062), w(0.020), w(0.007), Color::TRANSPARENT, 0.0),
    overlay_rim: RimLightStyle = RimLightStyle::new(w(0.082), w(0.028), w(0.009), Color::TRANSPARENT, 0.0),
    control_rim: RimLightStyle = RimLightStyle::new(w(0.038), w(0.010), w(0.032), w(0.014), 2.0),
    panel_shadow: ShadowStyle = sh(5.0, 16.0, -2.0, 0.54),
    panel_inner_shadow: ShadowStyle = sh(-1.5, 10.0, 0.0, 0.30),
    overlay_shadow: ShadowStyle = sh(12.0, 30.0, -4.0, 0.72),
    overlay_inner_shadow: ShadowStyle = sh(-1.5, 12.0, 0.0, 0.36),
    control_shadow: ShadowStyle = sh(2.0, 5.0, 0.0, 0.44),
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
    Color::linear(
        clamp01((f[0] + b[0] * inv) / out_a),
        clamp01((f[1] + b[1] * inv) / out_a),
        clamp01((f[2] + b[2] * inv) / out_a),
        out_a,
    )
}

pub fn relative_luminance(color: Color) -> f32 {
    let p = color.to_premul_linear();
    if !(p[3].is_finite() && p[3] > 1e-6) {
        return 0.0;
    }
    0.2126 * clamp01(p[0] / p[3]) + 0.7152 * clamp01(p[1] / p[3]) + 0.0722 * clamp01(p[2] / p[3])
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
    pub density: Density,
    pub reduce_motion: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub config: ThemeConfig,
    pub palette: TerminalPalette,
    pub density: DensityMetrics,
    pub radius: RadiusTokens,
    pub spacing: SpacingTokens,
    pub motion: MotionTokens,
    surfaces: [Arc<VisualStyle>; 6],
}

fn build_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 6] {
    let grad = |kind, start, end| GradientStyle { kind, start, end };
    let v = || VisualStyle::default();
    let glass = |blur, bg, t, b, rad, rim, s0, s1| {
        Arc::new(
            v().with_backdrop_blur(px(blur))
                .with_background(bg)
                .with_gradient(grad(GradientKind::Vertical, t, b))
                .with_radius(rad)
                .with_rim(rim)
                .with_shadow(s0)
                .with_inner_shadow(s1),
        )
    };
    [
        Arc::new(v().with_background(p.canvas).with_gradient(grad(
            GradientKind::Radial,
            p.canvas_ambient,
            p.canvas,
        ))),
        glass(
            PANEL_BACKDROP_BLUR_PX,
            p.glass_panel,
            p.glass_panel_top,
            p.glass_panel_bottom,
            r.panel,
            p.panel_rim,
            p.panel_shadow,
            p.panel_inner_shadow,
        ),
        glass(
            OVERLAY_BACKDROP_BLUR_PX,
            p.glass_overlay,
            p.glass_overlay_top,
            p.glass_overlay_bottom,
            r.overlay,
            p.overlay_rim,
            p.overlay_shadow,
            p.overlay_inner_shadow,
        ),
        Arc::new(
            v().with_background(p.content)
                .with_radius(r.control)
                .with_border(px(1.0), p.content_border),
        ),
        Arc::new(
            v().with_background(p.control)
                .with_gradient(grad(
                    GradientKind::Vertical,
                    p.control_top,
                    p.control_bottom,
                ))
                .with_radius(r.control)
                .with_rim(p.control_rim)
                .with_shadow(p.control_shadow),
        ),
        VisualStyle::default_arc(),
    ]
}

impl Theme {
    pub fn from_config(config: ThemeConfig) -> Arc<Self> {
        let (density, palette, radius) = (
            DensityMetrics::for_density(config.density),
            TerminalPalette::resolve(config.market_scheme),
            RadiusTokens::default(),
        );
        let surfaces = build_surfaces(&palette, &radius);
        Arc::new(Self {
            config,
            palette,
            density,
            radius,
            spacing: SpacingTokens::default(),
            motion: MotionTokens::default(),
            surfaces,
        })
    }
    pub fn dark() -> Arc<Self> {
        Self::from_config(ThemeConfig::default())
    }
    pub fn focus_ring(&self) -> FocusRingStyle {
        FocusRingStyle {
            width: px(2.0),
            offset: px(1.0),
            color: self.palette.focus_ring,
        }
    }
    pub(crate) fn surface_visual_arc(&self, role: SurfaceRole) -> Arc<VisualStyle> {
        Arc::clone(&self.surfaces[role as usize])
    }
    pub fn surface_visual(&self, role: SurfaceRole) -> VisualStyle {
        (*self.surfaces[role as usize]).clone()
    }
    pub fn text_style(&self, role: TextRole, color: Color) -> TextStyle {
        const SPEC: [(f32, u16, f32, bool); 9] = [
            (18.0, 600, 1.2, true),
            (14.0, 600, 1.3, false),
            (12.0, 600, 1.25, false),
            (0.0, 400, 1.4, false),
            (0.0, 400, 1.25, true),
            (11.5, 500, 1.25, false),
            (11.0, 400, 1.3, false),
            (10.5, 400, 1.2, true),
            (11.5, 400, 1.35, true),
        ];
        let (sz, w, lh, mono) = SPEC[role as usize];
        let mut ts = crate::kit::context::mono_ts(
            if sz == 0.0 {
                self.density.data_font_size
            } else {
                px(sz)
            },
            w,
            color,
            mono,
        );
        ts.line_height = lh;
        ts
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

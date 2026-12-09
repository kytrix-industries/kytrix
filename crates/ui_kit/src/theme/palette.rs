use ui_core::{
    color::Color,
    math::{LogicalPoint, px},
    style::{RimLightStyle, ShadowStyle},
};

use crate::theme::tokens::{Appearance, GlassParams, MarketColorScheme};

pub const OPTICAL_LIGHT_ANGLE_DEG: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartGlowTokens {
    pub candle_width: f32,
    pub candle_alpha: f32,
    pub active_candle_width: f32,
    pub active_candle_alpha: f32,
    pub line_width: f32,
    pub line_alpha: f32,
    pub depth_width: f32,
    pub depth_alpha: f32,
    pub beacon_width: f32,
    pub beacon_alpha: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObsidianPalette {
    pub canvas: Color,
    pub ambient_primary: Color,
    pub ambient_secondary: Color,
    pub glass_panel: Color,
    pub glass_raised: Color,
    pub glass_overlay: Color,
    pub sunken: Color,
    pub hover_veil: Color,
    pub active_veil: Color,
    pub divider: Color,
    pub scrim: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub text_dim: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub accent_border: Color,
    pub on_accent: Color,
    pub focus_ring: Color,
    pub market_up: Color,
    pub market_up_soft: Color,
    pub market_up_border: Color,
    pub market_down: Color,
    pub market_down_soft: Color,
    pub market_down_border: Color,
    pub warning: Color,
    pub warning_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub info: Color,
    pub info_soft: Color,
    pub chart_series: [Color; 6],
    pub grid_line: Color,
    pub panel_rim: RimLightStyle,
    pub overlay_rim: RimLightStyle,
    pub control_rim: RimLightStyle,
    pub panel_shadow: ShadowStyle,
    pub overlay_shadow: ShadowStyle,
    pub glow: ChartGlowTokens,
}

impl ObsidianPalette {
    pub fn resolve(appearance: Appearance, market: MarketColorScheme, glass: GlassParams) -> Self {
        let rm = glass.rim_scale;
        let gm = glass.glow_scale;
        let ashift = glass.alpha_shift;

        match appearance {
            Appearance::Dark => {
                let green = Color::hex(0x34E0A1);
                let red = Color::hex(0xF75C6E);
                let (up, down) = match market {
                    MarketColorScheme::International => (green, red),
                    MarketColorScheme::Asia => (red, green),
                };
                let accent = Color::hex(0xDCE5F2);
                let hairline = Color::srgb(0.90, 0.93, 0.96, (0.048 * rm).clamp(0.02, 0.16));
                Self {
                    canvas: Color::hex(0x090A0C),
                    ambient_primary: Color::srgb(0.84, 0.88, 0.95, 0.018),
                    ambient_secondary: Color::srgb(0.58, 0.65, 0.74, 0.012),
                    glass_panel: Color::srgb(
                        18.0 / 255.0,
                        19.0 / 255.0,
                        22.0 / 255.0,
                        (0.80 + ashift).clamp(0.62, 0.94),
                    ),
                    glass_raised: Color::srgb(
                        26.0 / 255.0,
                        28.0 / 255.0,
                        32.0 / 255.0,
                        (0.84 + ashift).clamp(0.66, 0.96),
                    ),
                    glass_overlay: Color::srgb(
                        22.0 / 255.0,
                        24.0 / 255.0,
                        28.0 / 255.0,
                        (0.86 + ashift).clamp(0.70, 0.96),
                    ),
                    sunken: Color::srgb(5.0 / 255.0, 6.0 / 255.0, 8.0 / 255.0, 0.66),
                    hover_veil: Color::srgb(1.0, 1.0, 1.0, 0.016),
                    active_veil: Color::srgb(1.0, 1.0, 1.0, 0.032),
                    divider: Color::srgb(1.0, 1.0, 1.0, 0.026),
                    scrim: Color::srgb(0.0, 0.0, 0.0, 0.56),
                    text_primary: Color::hex(0xF2F4F7),
                    text_secondary: Color::hex(0xA4AAB4),
                    text_muted: Color::hex(0x767D89),
                    text_dim: Color::hex(0x545B66),
                    accent,
                    accent_soft: accent.with_opacity(0.038),
                    accent_border: accent.with_opacity(0.24),
                    on_accent: Color::hex(0x090A0C),
                    focus_ring: accent.with_opacity(0.65),
                    market_up: up,
                    market_up_soft: up.with_opacity(0.055),
                    market_up_border: up.with_opacity(0.26),
                    market_down: down,
                    market_down_soft: down.with_opacity(0.055),
                    market_down_border: down.with_opacity(0.26),
                    warning: Color::hex(0xEAB349),
                    warning_soft: Color::hex(0xEAB349).with_opacity(0.052),
                    danger: Color::hex(0xF75C6E),
                    danger_soft: Color::hex(0xF75C6E).with_opacity(0.055),
                    info: Color::hex(0x8AB8F5),
                    info_soft: Color::hex(0x8AB8F5).with_opacity(0.055),
                    chart_series: [
                        Color::hex(0x8AB8F5),
                        Color::hex(0xEAB349),
                        Color::hex(0xB794F4),
                        Color::hex(0x4FD1C5),
                        Color::hex(0xF687B3),
                        Color::hex(0xA0AEC0),
                    ],
                    grid_line: Color::srgb(0.90, 0.93, 0.96, 0.020),
                    panel_rim: RimLightStyle::new(
                        OPTICAL_LIGHT_ANGLE_DEG,
                        Color::srgb(1.0, 1.0, 1.0, (0.64 * rm).clamp(0.22, 0.90)),
                        Color::srgb(1.0, 1.0, 1.0, (0.42 * rm).clamp(0.15, 0.72)),
                        hairline,
                        Color::srgb(1.0, 1.0, 1.0, (0.015 * rm).clamp(0.005, 0.04)),
                        76.0,
                    ),
                    overlay_rim: RimLightStyle::new(
                        OPTICAL_LIGHT_ANGLE_DEG,
                        Color::srgb(1.0, 1.0, 1.0, (0.76 * rm).clamp(0.30, 0.96)),
                        Color::srgb(1.0, 1.0, 1.0, (0.50 * rm).clamp(0.18, 0.80)),
                        Color::srgb(0.92, 0.95, 0.98, (0.07 * rm).clamp(0.03, 0.20)),
                        Color::srgb(1.0, 1.0, 1.0, (0.020 * rm).clamp(0.008, 0.05)),
                        68.0,
                    ),
                    control_rim: RimLightStyle::new(
                        OPTICAL_LIGHT_ANGLE_DEG,
                        Color::srgb(1.0, 1.0, 1.0, (0.52 * rm).clamp(0.18, 0.82)),
                        Color::srgb(1.0, 1.0, 1.0, (0.34 * rm).clamp(0.12, 0.62)),
                        Color::srgb(0.90, 0.93, 0.96, (0.065 * rm).clamp(0.03, 0.18)),
                        Color::srgb(1.0, 1.0, 1.0, (0.012 * rm).clamp(0.004, 0.035)),
                        28.0,
                    ),
                    panel_shadow: ShadowStyle {
                        offset: LogicalPoint::new(px(0.0), px(4.0)),
                        blur: px(16.0),
                        spread: px(-6.0),
                        color: Color::srgb(0.0, 0.0, 0.0, 0.56),
                    },
                    overlay_shadow: ShadowStyle {
                        offset: LogicalPoint::new(px(0.0), px(10.0)),
                        blur: px(28.0),
                        spread: px(-6.0),
                        color: Color::srgb(0.0, 0.0, 0.0, 0.72),
                    },
                    glow: ChartGlowTokens {
                        candle_width: 4.5 * gm,
                        candle_alpha: (0.16 * gm).clamp(0.04, 0.40),
                        active_candle_width: 9.0 * gm,
                        active_candle_alpha: (0.34 * gm).clamp(0.10, 0.60),
                        line_width: 4.5 * gm,
                        line_alpha: (0.26 * gm).clamp(0.08, 0.50),
                        depth_width: 4.0 * gm,
                        depth_alpha: (0.30 * gm).clamp(0.08, 0.55),
                        beacon_width: 6.5 * gm,
                        beacon_alpha: (0.34 * gm).clamp(0.10, 0.60),
                    },
                }
            }
            Appearance::Light => {
                let green = Color::hex(0x067A54);
                let red = Color::hex(0xC51F3E);
                let (up, down) = match market {
                    MarketColorScheme::International => (green, red),
                    MarketColorScheme::Asia => (red, green),
                };
                let accent = Color::hex(0x18202C);
                let hairline = Color::srgb(0.09, 0.11, 0.15, (0.20 * rm).clamp(0.10, 0.34));
                Self {
                    canvas: Color::hex(0xD4DAE3),
                    ambient_primary: Color::srgb(0.56, 0.64, 0.78, 0.14),
                    ambient_secondary: Color::srgb(0.72, 0.77, 0.85, 0.16),
                    glass_panel: Color::srgb(1.0, 1.0, 1.0, (0.76 + ashift).clamp(0.60, 0.92)),
                    glass_raised: Color::srgb(1.0, 1.0, 1.0, (0.86 + ashift).clamp(0.70, 0.96)),
                    glass_overlay: Color::srgb(1.0, 1.0, 1.0, (0.91 + ashift).clamp(0.76, 0.98)),
                    sunken: Color::srgb(15.0 / 255.0, 18.0 / 255.0, 24.0 / 255.0, 0.055),
                    hover_veil: Color::srgb(18.0 / 255.0, 22.0 / 255.0, 30.0 / 255.0, 0.05),
                    active_veil: Color::srgb(18.0 / 255.0, 22.0 / 255.0, 30.0 / 255.0, 0.09),
                    divider: Color::srgb(18.0 / 255.0, 22.0 / 255.0, 30.0 / 255.0, 0.095),
                    scrim: Color::srgb(12.0 / 255.0, 16.0 / 255.0, 24.0 / 255.0, 0.34),
                    text_primary: Color::hex(0x111318),
                    text_secondary: Color::hex(0x464D5B),
                    text_muted: Color::hex(0x636B7A),
                    text_dim: Color::hex(0x8C94A3),
                    accent,
                    accent_soft: accent.with_opacity(0.09),
                    accent_border: accent.with_opacity(0.28),
                    on_accent: Color::hex(0xFFFFFF),
                    focus_ring: Color::hex(0x2563EB).with_opacity(0.75),
                    market_up: up,
                    market_up_soft: up.with_opacity(0.11),
                    market_up_border: up.with_opacity(0.30),
                    market_down: down,
                    market_down_soft: down.with_opacity(0.11),
                    market_down_border: down.with_opacity(0.30),
                    warning: Color::hex(0x9A5B04),
                    warning_soft: Color::hex(0xB87308).with_opacity(0.12),
                    danger: Color::hex(0xC51F3E),
                    danger_soft: Color::hex(0xC51F3E).with_opacity(0.11),
                    info: Color::hex(0x1D5ED4),
                    info_soft: Color::hex(0x1D5ED4).with_opacity(0.11),
                    chart_series: [
                        Color::hex(0x1D5ED4),
                        Color::hex(0xB46A06),
                        Color::hex(0x6D28D9),
                        Color::hex(0x0D7D72),
                        Color::hex(0xBE185D),
                        Color::hex(0x4B5563),
                    ],
                    grid_line: Color::srgb(18.0 / 255.0, 22.0 / 255.0, 30.0 / 255.0, 0.075),
                    panel_rim: RimLightStyle::new(
                        OPTICAL_LIGHT_ANGLE_DEG,
                        Color::srgb(1.0, 1.0, 1.0, (0.98 * rm).clamp(0.50, 1.0)),
                        Color::srgb(1.0, 1.0, 1.0, (0.76 * rm).clamp(0.38, 0.95)),
                        hairline,
                        Color::srgb(1.0, 1.0, 1.0, (0.24 * rm).clamp(0.08, 0.42)),
                        76.0,
                    ),
                    overlay_rim: RimLightStyle::new(
                        OPTICAL_LIGHT_ANGLE_DEG,
                        Color::srgb(1.0, 1.0, 1.0, 1.0),
                        Color::srgb(1.0, 1.0, 1.0, (0.86 * rm).clamp(0.45, 1.0)),
                        Color::srgb(0.09, 0.11, 0.15, (0.20 * rm).clamp(0.10, 0.34)),
                        Color::srgb(1.0, 1.0, 1.0, (0.30 * rm).clamp(0.10, 0.48)),
                        68.0,
                    ),
                    control_rim: RimLightStyle::new(
                        OPTICAL_LIGHT_ANGLE_DEG,
                        Color::srgb(1.0, 1.0, 1.0, (0.95 * rm).clamp(0.48, 1.0)),
                        Color::srgb(1.0, 1.0, 1.0, (0.72 * rm).clamp(0.35, 0.92)),
                        Color::srgb(0.09, 0.11, 0.15, (0.18 * rm).clamp(0.10, 0.30)),
                        Color::srgb(1.0, 1.0, 1.0, (0.20 * rm).clamp(0.06, 0.36)),
                        28.0,
                    ),
                    panel_shadow: ShadowStyle {
                        offset: LogicalPoint::new(px(0.0), px(3.0)),
                        blur: px(14.0),
                        spread: px(-5.0),
                        color: Color::srgb(0.06, 0.08, 0.12, 0.13),
                    },
                    overlay_shadow: ShadowStyle {
                        offset: LogicalPoint::new(px(0.0), px(10.0)),
                        blur: px(26.0),
                        spread: px(-6.0),
                        color: Color::srgb(0.06, 0.08, 0.12, 0.22),
                    },
                    glow: ChartGlowTokens {
                        candle_width: 3.0 * gm,
                        candle_alpha: (0.07 * gm).clamp(0.02, 0.20),
                        active_candle_width: 6.5 * gm,
                        active_candle_alpha: (0.16 * gm).clamp(0.05, 0.32),
                        line_width: 3.5 * gm,
                        line_alpha: (0.13 * gm).clamp(0.04, 0.26),
                        depth_width: 3.5 * gm,
                        depth_alpha: (0.15 * gm).clamp(0.04, 0.30),
                        beacon_width: 5.5 * gm,
                        beacon_alpha: (0.18 * gm).clamp(0.06, 0.36),
                    },
                }
            }
        }
    }
}

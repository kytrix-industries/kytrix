pub mod contrast;
pub mod palette;
pub mod tokens;

use std::sync::Arc;

pub use contrast::{apca_lc, blend_over, relative_luminance, wcag_contrast_ratio};
pub use palette::{ChartGlowTokens, OPTICAL_LIGHT_ANGLE_DEG, ObsidianPalette};
pub use tokens::{
    Appearance, ControlSize, Density, DensityMetrics, GlassParams, GlassRestraint,
    MarketColorScheme, MotionTokens, RadiusTokens, SpacingTokens, SurfaceRole, TextRole, TypeSpec,
    TypographyTokens,
};
use ui_core::{
    color::Color,
    math::{LogicalPx, px},
    reactive::{ReactiveRuntime, Signal},
    style::{FocusRingStyle, GradientKind, GradientStyle, VisualStyle},
    text::TextStyle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThemeConfig {
    pub appearance: Appearance,
    pub market_scheme: MarketColorScheme,
    pub density: Density,
    pub restraint: GlassRestraint,
    pub reduce_motion: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            appearance: Appearance::Dark,
            market_scheme: MarketColorScheme::International,
            density: Density::Balanced,
            restraint: GlassRestraint::Standard,
            reduce_motion: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub config: ThemeConfig,
    pub palette: ObsidianPalette,
    pub glass: GlassParams,
    pub density: DensityMetrics,
    pub radius: RadiusTokens,
    pub spacing: SpacingTokens,
    pub typography: TypographyTokens,
    pub motion: MotionTokens,
}

impl Theme {
    pub fn from_config(config: ThemeConfig) -> Arc<Self> {
        let glass = GlassParams::for_restraint(config.restraint);
        let density = DensityMetrics::for_density(config.density);
        let palette = ObsidianPalette::resolve(config.appearance, config.market_scheme, glass);
        let typography = TypographyTokens::for_density(density);
        Arc::new(Self {
            config,
            palette,
            glass,
            density,
            radius: RadiusTokens::default(),
            spacing: SpacingTokens::default(),
            typography,
            motion: MotionTokens::default(),
        })
    }

    pub fn dark() -> Arc<Self> {
        Self::from_config(ThemeConfig::default())
    }

    pub fn light() -> Arc<Self> {
        Self::from_config(ThemeConfig {
            appearance: Appearance::Light,
            ..Default::default()
        })
    }

    pub fn focus_ring(&self) -> FocusRingStyle {
        FocusRingStyle {
            width: px(2.0),
            offset: px(1.0),
            color: self.palette.focus_ring,
        }
    }

    pub fn surface_visual(&self, role: SurfaceRole) -> VisualStyle {
        match role {
            SurfaceRole::Canvas => VisualStyle::default()
                .with_background(self.palette.canvas)
                .with_gradient(GradientStyle {
                    kind: GradientKind::Radial,
                    start: blend_over(self.palette.ambient_primary, self.palette.canvas),
                    end: self.palette.canvas,
                }),
            SurfaceRole::GlassPanel => VisualStyle::default()
                .with_backdrop_blur(self.glass.panel_blur)
                .with_background(self.palette.glass_panel)
                .with_radius(self.radius.panel)
                .with_border(px(1.0), self.palette.panel_rim.base_hairline)
                .with_rim(self.palette.panel_rim)
                .with_shadow(self.palette.panel_shadow),
            SurfaceRole::GlassOverlay => VisualStyle::default()
                .with_backdrop_blur(self.glass.overlay_blur)
                .with_background(self.palette.glass_overlay)
                .with_radius(self.radius.overlay)
                .with_border(px(1.0), self.palette.overlay_rim.base_hairline)
                .with_rim(self.palette.overlay_rim)
                .with_shadow(self.palette.overlay_shadow),
            SurfaceRole::ElevatedControl => VisualStyle::default()
                .with_backdrop_blur(self.glass.control_blur)
                .with_background(self.palette.glass_raised)
                .with_radius(self.radius.control)
                .with_border(px(1.0), self.palette.control_rim.base_hairline)
                .with_rim(self.palette.control_rim),
            SurfaceRole::Sunken => VisualStyle::default()
                .with_background(self.palette.sunken)
                .with_radius(self.radius.control)
                .with_border(px(1.0), self.palette.divider),
            SurfaceRole::FlatRow => VisualStyle::default(),
        }
    }

    pub fn text_style(&self, role: TextRole, color: Color) -> TextStyle {
        let spec = self.typography.spec(role);
        let mut ts = TextStyle::default()
            .with_size(spec.size)
            .with_weight(spec.weight)
            .with_color(color);
        ts.line_height = spec.line_height;
        ts.tabular_nums = spec.tabular_nums;
        if spec.monospace {
            ts.font_family = smol_str::SmolStr::new_static("monospace");
        }
        ts
    }

    pub fn backdrop_blur_for(&self, role: SurfaceRole) -> LogicalPx {
        match role {
            SurfaceRole::GlassPanel => self.glass.panel_blur,
            SurfaceRole::GlassOverlay => self.glass.overlay_blur,
            SurfaceRole::ElevatedControl => self.glass.control_blur,
            SurfaceRole::Canvas | SurfaceRole::Sunken | SurfaceRole::FlatRow => LogicalPx::ZERO,
        }
    }

    pub fn market_color(&self, positive: bool) -> Color {
        if positive {
            self.palette.market_up
        } else {
            self.palette.market_down
        }
    }

    pub fn market_soft(&self, positive: bool) -> Color {
        if positive {
            self.palette.market_up_soft
        } else {
            self.palette.market_down_soft
        }
    }

    pub fn market_border(&self, positive: bool) -> Color {
        if positive {
            self.palette.market_up_border
        } else {
            self.palette.market_down_border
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
        let signal = rt.create_signal(Theme::from_config(config));
        Self { signal }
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

    pub fn toggle_appearance(self, rt: &mut ReactiveRuntime) {
        let mut cfg = self.get_untracked(rt).config;
        cfg.appearance = match cfg.appearance {
            Appearance::Dark => Appearance::Light,
            Appearance::Light => Appearance::Dark,
        };
        self.set_config(rt, cfg);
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

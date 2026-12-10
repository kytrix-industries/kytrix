pub mod contrast;
pub mod palette;
pub mod tokens;

use std::sync::Arc;

pub use contrast::{apca_lc, blend_over, relative_luminance, wcag_contrast_ratio};
pub use palette::{
    ChartGlowTokens, OVERLAY_BACKDROP_BLUR_PX, PANEL_BACKDROP_BLUR_PX, TerminalPalette,
};
pub use tokens::{
    ControlSize, Density, DensityMetrics, MarketColorScheme, MotionTokens, RadiusTokens,
    SpacingTokens, SurfaceRole, TextRole, TypeSpec, TypographyTokens,
};
use ui_core::{
    color::Color,
    math::{LogicalPx, px},
    reactive::{ReactiveRuntime, Signal},
    style::{FocusRingStyle, GradientKind, GradientStyle, VisualStyle},
    text::TextStyle,
};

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
    pub typography: TypographyTokens,
    pub motion: MotionTokens,
}

impl Theme {
    pub fn from_config(config: ThemeConfig) -> Arc<Self> {
        let density = DensityMetrics::for_density(config.density);
        let palette = TerminalPalette::resolve(config.market_scheme);
        let typography = TypographyTokens::for_density(density);
        Arc::new(Self {
            config,
            palette,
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
                    start: self.palette.canvas_ambient,
                    end: self.palette.canvas,
                }),
            SurfaceRole::GlassPanel => VisualStyle::default()
                .with_backdrop_blur(px(PANEL_BACKDROP_BLUR_PX))
                .with_background(self.palette.glass_panel)
                .with_gradient(GradientStyle {
                    kind: GradientKind::Vertical,
                    start: self.palette.glass_panel_top,
                    end: self.palette.glass_panel_bottom,
                })
                .with_radius(self.radius.panel)
                .with_border(px(1.0), self.palette.panel_rim.bottom_hairline)
                .with_rim(self.palette.panel_rim)
                .with_shadow(self.palette.panel_shadow)
                .with_inner_shadow(self.palette.panel_inner_shadow),
            SurfaceRole::GlassOverlay => VisualStyle::default()
                .with_backdrop_blur(px(OVERLAY_BACKDROP_BLUR_PX))
                .with_background(self.palette.glass_overlay)
                .with_gradient(GradientStyle {
                    kind: GradientKind::Vertical,
                    start: self.palette.glass_overlay_top,
                    end: self.palette.glass_overlay_bottom,
                })
                .with_radius(self.radius.overlay)
                .with_border(px(1.0), self.palette.overlay_rim.bottom_hairline)
                .with_rim(self.palette.overlay_rim)
                .with_shadow(self.palette.overlay_shadow)
                .with_inner_shadow(self.palette.overlay_inner_shadow),
            SurfaceRole::Content => VisualStyle::default()
                .with_background(self.palette.content)
                .with_radius(self.radius.control)
                .with_border(px(1.0), self.palette.content_border),
            SurfaceRole::Control => VisualStyle::default()
                .with_background(self.palette.control)
                .with_gradient(GradientStyle {
                    kind: GradientKind::Vertical,
                    start: self.palette.control_top,
                    end: self.palette.control_bottom,
                })
                .with_radius(self.radius.control)
                .with_border(px(1.0), self.palette.control_rim.bottom_hairline)
                .with_rim(self.palette.control_rim)
                .with_shadow(self.palette.control_shadow),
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
            SurfaceRole::GlassPanel => px(PANEL_BACKDROP_BLUR_PX),
            SurfaceRole::GlassOverlay => px(OVERLAY_BACKDROP_BLUR_PX),
            SurfaceRole::Canvas
            | SurfaceRole::Content
            | SurfaceRole::Control
            | SurfaceRole::FlatRow => LogicalPx::ZERO,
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

    pub fn toggle_market_scheme(self, rt: &mut ReactiveRuntime) {
        let mut cfg = self.get_untracked(rt).config;
        cfg.market_scheme = match cfg.market_scheme {
            MarketColorScheme::International => MarketColorScheme::Asia,
            MarketColorScheme::Asia => MarketColorScheme::International,
        };
        self.set_config(rt, cfg);
    }
}

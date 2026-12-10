use ui_core::{
    animation::{Easing, RepeatMode, SpringConfig, TransitionCurve},
    math::{CornerRadii, LogicalPx, px},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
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
pub enum GlassRestraint {
    Subtle,
    #[default]
    Standard,
    Crisp,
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
    Canvas,
    GlassPanel,
    GlassOverlay,
    ElevatedControl,
    Sunken,
    FlatRow,
}

impl SurfaceRole {
    pub const fn allows_backdrop_blur(self) -> bool {
        matches!(
            self,
            Self::GlassPanel | Self::GlassOverlay | Self::ElevatedControl
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadiusTokens {
    pub none: LogicalPx,
    pub micro: LogicalPx,
    pub control: LogicalPx,
    pub panel: LogicalPx,
    pub overlay: LogicalPx,
    pub pill: LogicalPx,
}

impl Default for RadiusTokens {
    fn default() -> Self {
        Self {
            none: px(0.0),
            micro: px(2.0),
            control: px(3.0),
            panel: px(4.0),
            overlay: px(5.0),
            pill: px(999.0),
        }
    }
}

impl RadiusTokens {
    pub const fn control_radii(self) -> CornerRadii {
        CornerRadii::all(self.control)
    }

    pub const fn panel_radii(self) -> CornerRadii {
        CornerRadii::all(self.panel)
    }

    pub const fn overlay_radii(self) -> CornerRadii {
        CornerRadii::all(self.overlay)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingTokens {
    pub xxs: LogicalPx,
    pub xs: LogicalPx,
    pub sm: LogicalPx,
    pub md: LogicalPx,
    pub lg: LogicalPx,
    pub xl: LogicalPx,
    pub xxl: LogicalPx,
}

impl Default for SpacingTokens {
    fn default() -> Self {
        Self {
            xxs: px(2.0),
            xs: px(4.0),
            sm: px(6.0),
            md: px(8.0),
            lg: px(12.0),
            xl: px(16.0),
            xxl: px(24.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DensityMetrics {
    pub row_height: LogicalPx,
    pub control_xs: LogicalPx,
    pub control_sm: LogicalPx,
    pub control_md: LogicalPx,
    pub panel_padding: LogicalPx,
    pub panel_gap: LogicalPx,
    pub header_height: LogicalPx,
    pub data_font_size: LogicalPx,
}

impl DensityMetrics {
    pub const fn for_density(density: Density) -> Self {
        match density {
            Density::Compact => Self {
                row_height: px(22.0),
                control_xs: px(20.0),
                control_sm: px(24.0),
                control_md: px(28.0),
                panel_padding: px(8.0),
                panel_gap: px(6.0),
                header_height: px(28.0),
                data_font_size: px(11.5),
            },
            Density::Balanced => Self {
                row_height: px(26.0),
                control_xs: px(22.0),
                control_sm: px(26.0),
                control_md: px(30.0),
                panel_padding: px(10.0),
                panel_gap: px(8.0),
                header_height: px(30.0),
                data_font_size: px(12.0),
            },
            Density::Comfortable => Self {
                row_height: px(30.0),
                control_xs: px(24.0),
                control_sm: px(28.0),
                control_md: px(34.0),
                panel_padding: px(12.0),
                panel_gap: px(10.0),
                header_height: px(34.0),
                data_font_size: px(12.5),
            },
        }
    }

    pub const fn control_height(self, size: ControlSize) -> LogicalPx {
        match size {
            ControlSize::Xs => self.control_xs,
            ControlSize::Sm => self.control_sm,
            ControlSize::Md => self.control_md,
        }
    }

    pub const fn control_pad_x(self, size: ControlSize) -> LogicalPx {
        match size {
            ControlSize::Xs => px(7.0),
            ControlSize::Sm => px(10.0),
            ControlSize::Md => px(12.0),
        }
    }

    pub const fn control_font_size(self, size: ControlSize) -> LogicalPx {
        match size {
            ControlSize::Xs => px(11.0),
            ControlSize::Sm => self.data_font_size,
            ControlSize::Md => px(12.5),
        }
    }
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypeSpec {
    pub size: LogicalPx,
    pub weight: u16,
    pub line_height: f32,
    pub tabular_nums: bool,
    pub monospace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TypographyTokens {
    pub kpi: TypeSpec,
    pub heading: TypeSpec,
    pub panel_title: TypeSpec,
    pub body: TypeSpec,
    pub numeric: TypeSpec,
    pub label: TypeSpec,
    pub meta: TypeSpec,
    pub micro: TypeSpec,
    pub code: TypeSpec,
}

impl TypographyTokens {
    pub const fn for_density(metrics: DensityMetrics) -> Self {
        Self {
            kpi: TypeSpec {
                size: px(18.0),
                weight: 600,
                line_height: 1.2,
                tabular_nums: true,
                monospace: true,
            },
            heading: TypeSpec {
                size: px(14.0),
                weight: 600,
                line_height: 1.3,
                tabular_nums: false,
                monospace: false,
            },
            panel_title: TypeSpec {
                size: px(12.0),
                weight: 600,
                line_height: 1.25,
                tabular_nums: false,
                monospace: false,
            },
            body: TypeSpec {
                size: metrics.data_font_size,
                weight: 400,
                line_height: 1.4,
                tabular_nums: false,
                monospace: false,
            },
            numeric: TypeSpec {
                size: metrics.data_font_size,
                weight: 400,
                line_height: 1.25,
                tabular_nums: true,
                monospace: true,
            },
            label: TypeSpec {
                size: px(11.5),
                weight: 500,
                line_height: 1.25,
                tabular_nums: false,
                monospace: false,
            },
            meta: TypeSpec {
                size: px(11.0),
                weight: 400,
                line_height: 1.3,
                tabular_nums: false,
                monospace: false,
            },
            micro: TypeSpec {
                size: px(10.5),
                weight: 400,
                line_height: 1.2,
                tabular_nums: true,
                monospace: true,
            },
            code: TypeSpec {
                size: px(11.5),
                weight: 400,
                line_height: 1.35,
                tabular_nums: true,
                monospace: true,
            },
        }
    }

    pub const fn spec(self, role: TextRole) -> TypeSpec {
        match role {
            TextRole::Kpi => self.kpi,
            TextRole::Heading => self.heading,
            TextRole::PanelTitle => self.panel_title,
            TextRole::Body => self.body,
            TextRole::Numeric => self.numeric,
            TextRole::Label => self.label,
            TextRole::Meta => self.meta,
            TextRole::Micro => self.micro,
            TextRole::Code => self.code,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassParams {
    pub panel_blur: LogicalPx,
    pub overlay_blur: LogicalPx,
    pub control_blur: LogicalPx,
    pub rim_scale: f32,
    pub glow_scale: f32,
    pub alpha_shift: f32,
}

impl GlassParams {
    pub const fn for_restraint(restraint: GlassRestraint) -> Self {
        match restraint {
            GlassRestraint::Subtle => Self {
                panel_blur: px(7.0),
                overlay_blur: px(14.0),
                control_blur: px(5.0),
                rim_scale: 0.72,
                glow_scale: 0.60,
                alpha_shift: 0.08,
            },
            GlassRestraint::Standard => Self {
                panel_blur: px(12.0),
                overlay_blur: px(20.0),
                control_blur: px(8.0),
                rim_scale: 1.0,
                glow_scale: 1.0,
                alpha_shift: 0.0,
            },
            GlassRestraint::Crisp => Self {
                panel_blur: px(16.0),
                overlay_blur: px(26.0),
                control_blur: px(10.0),
                rim_scale: 1.28,
                glow_scale: 1.32,
                alpha_shift: -0.08,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionTokens {
    pub hover_curve: TransitionCurve,
    pub press_curve: TransitionCurve,
    pub overlay_curve: TransitionCurve,
    pub overlay_exit_curve: TransitionCurve,
    pub tick_flash_curve: TransitionCurve,
    pub switch_spring: SpringConfig,
    pub spinner_period_s: f64,
    pub hover_duration_s: f64,
    pub press_duration_s: f64,
    pub overlay_enter_s: f64,
    pub overlay_exit_s: f64,
    pub tooltip_delay_s: f64,
    pub press_scale: f32,
    pub overlay_scale_from: f32,
    pub overlay_enter_offset_px: f32,
    pub overlay_exit_offset_px: f32,
    pub rim_boost_hover: f32,
    pub rim_boost_press: f32,
}

impl Default for MotionTokens {
    fn default() -> Self {
        Self {
            hover_curve: TransitionCurve::Timed {
                duration_s: 0.11,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            press_curve: TransitionCurve::Timed {
                duration_s: 0.07,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            overlay_curve: TransitionCurve::Timed {
                duration_s: 0.15,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            overlay_exit_curve: TransitionCurve::Timed {
                duration_s: 0.11,
                easing: Easing::EaseIn,
                repeat: RepeatMode::Once,
            },
            tick_flash_curve: TransitionCurve::Timed {
                duration_s: 0.42,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            switch_spring: SpringConfig::SNAPPY,
            spinner_period_s: 0.9,
            hover_duration_s: 0.11,
            press_duration_s: 0.07,
            overlay_enter_s: 0.15,
            overlay_exit_s: 0.11,
            tooltip_delay_s: 0.35,
            press_scale: 0.98,
            overlay_scale_from: 0.97,
            overlay_enter_offset_px: 4.0,
            overlay_exit_offset_px: 3.0,
            rim_boost_hover: 1.35,
            rim_boost_press: 0.80,
        }
    }
}

use ui_core::{
    chart::{ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    math::{LogicalPoint, LogicalPx, px},
    style::LayoutStyle,
    tree::NodeId,
};

use crate::kit::UiContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconName {
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    ChevronRight,
    Check,
    Minus,
    Plus,
    Close,
    Search,
    Filter,
    Sliders,
    SortAsc,
    SortDesc,
    ArrowUp,
    ArrowDown,
    Refresh,
    Copy,
    Pin,
    Lock,
    Unlock,
    Eye,
    EyeOff,
    AlertTriangle,
    Info,
    CheckCircle,
    XCircle,
    Settings,
    Bell,
    Maximize,
    Minimize,
    ExternalLink,
    MoreHorizontal,
    MoreVertical,
    Terminal,
    Sun,
    Moon,
    VolumeOn,
    VolumeOff,
    Trash,
    Repeat,
    Play,
    Globe,
    Grid,
    Table,
    Layers,
    Wallet,
    Calendar,
    Activity,
    Flame,
    Compass,
    Clock,
    FilterOff,
    ArrowLeft,
    Link,
}

#[derive(Clone, Copy, Debug)]
pub struct Icon {
    pub name: IconName,
    pub size: LogicalPx,
    pub color: Option<Color>,
    pub stroke_width: f32,
}

impl Icon {
    pub const fn new(name: IconName) -> Self {
        Self {
            name,
            size: px(14.0),
            color: None,
            stroke_width: 1.45,
        }
    }

    pub const fn size(mut self, size: LogicalPx) -> Self {
        self.size = size;
        self
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    pub const fn stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = width;
        self
    }

    pub fn build_chart(&self, color: Color) -> ChartContent {
        let s = self.size.value().max(6.0);
        let sw = px((self.stroke_width * (s / 14.0)).clamp(1.0, 2.5));
        let mut content = ChartContent::default();

        let stroke = |content: &mut ChartContent, coords: &[(f32, f32)], closed: bool| {
            let pts: Vec<LogicalPoint> = coords
                .iter()
                .map(|&(u, v)| LogicalPoint::new(px(u * s), px(v * s)))
                .collect();
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(pts, sw, color).closed(closed),
            ));
        };
        let circle = |content: &mut ChartContent, cx: f32, cy: f32, r: f32, segs: usize| {
            let mut pts = Vec::with_capacity(segs);
            for i in 0..segs {
                let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                pts.push(LogicalPoint::new(
                    px((cx + r * a.cos()) * s),
                    px((cy + r * a.sin()) * s),
                ));
            }
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(pts, sw, color).closed(true),
            ));
        };
        let dot = |content: &mut ChartContent, cx: f32, cy: f32, r: f32| {
            content
                .layers
                .push(ChartLayer::Discs(vec![DiscInstance::new(
                    LogicalPoint::new(px(cx * s), px(cy * s)),
                    (r * s).max(0.9),
                    color,
                )]));
        };

        match self.name {
            IconName::ChevronDown => stroke(
                &mut content,
                &[(0.22, 0.36), (0.50, 0.66), (0.78, 0.36)],
                false,
            ),
            IconName::ChevronUp => stroke(
                &mut content,
                &[(0.22, 0.64), (0.50, 0.34), (0.78, 0.64)],
                false,
            ),
            IconName::ChevronLeft => stroke(
                &mut content,
                &[(0.64, 0.22), (0.34, 0.50), (0.64, 0.78)],
                false,
            ),
            IconName::ChevronRight => stroke(
                &mut content,
                &[(0.36, 0.22), (0.66, 0.50), (0.36, 0.78)],
                false,
            ),
            IconName::Check => stroke(
                &mut content,
                &[(0.18, 0.54), (0.42, 0.76), (0.82, 0.26)],
                false,
            ),
            IconName::Minus => stroke(&mut content, &[(0.20, 0.50), (0.80, 0.50)], false),
            IconName::Plus => {
                stroke(&mut content, &[(0.20, 0.50), (0.80, 0.50)], false);
                stroke(&mut content, &[(0.50, 0.20), (0.50, 0.80)], false);
            }
            IconName::Close => {
                stroke(&mut content, &[(0.24, 0.24), (0.76, 0.76)], false);
                stroke(&mut content, &[(0.76, 0.24), (0.24, 0.76)], false);
            }
            IconName::Search => {
                circle(&mut content, 0.44, 0.44, 0.26, 16);
                stroke(&mut content, &[(0.63, 0.63), (0.84, 0.84)], false);
            }
            IconName::Filter => {
                stroke(
                    &mut content,
                    &[
                        (0.16, 0.22),
                        (0.84, 0.22),
                        (0.58, 0.54),
                        (0.58, 0.82),
                        (0.42, 0.74),
                        (0.42, 0.54),
                    ],
                    true,
                );
            }
            IconName::Sliders => {
                stroke(&mut content, &[(0.16, 0.30), (0.84, 0.30)], false);
                stroke(&mut content, &[(0.16, 0.70), (0.84, 0.70)], false);
                dot(&mut content, 0.36, 0.30, 0.09);
                dot(&mut content, 0.66, 0.70, 0.09);
            }
            IconName::SortAsc => stroke(
                &mut content,
                &[(0.28, 0.62), (0.50, 0.34), (0.72, 0.62)],
                true,
            ),
            IconName::SortDesc => stroke(
                &mut content,
                &[(0.28, 0.38), (0.50, 0.66), (0.72, 0.38)],
                true,
            ),
            IconName::ArrowUp => {
                stroke(&mut content, &[(0.50, 0.82), (0.50, 0.20)], false);
                stroke(
                    &mut content,
                    &[(0.24, 0.44), (0.50, 0.18), (0.76, 0.44)],
                    false,
                );
            }
            IconName::ArrowDown => {
                stroke(&mut content, &[(0.50, 0.18), (0.50, 0.80)], false);
                stroke(
                    &mut content,
                    &[(0.24, 0.56), (0.50, 0.82), (0.76, 0.56)],
                    false,
                );
            }
            IconName::Refresh => {
                let mut arc = Vec::with_capacity(14);
                for i in 0..14 {
                    let a = -0.3 + (i as f32 / 13.0) * 5.1;
                    arc.push((0.50 + 0.30 * a.cos(), 0.50 + 0.30 * a.sin()));
                }
                stroke(&mut content, &arc, false);
                stroke(
                    &mut content,
                    &[(0.66, 0.18), (0.82, 0.22), (0.76, 0.38)],
                    false,
                );
            }
            IconName::Copy => {
                stroke(
                    &mut content,
                    &[(0.34, 0.34), (0.82, 0.34), (0.82, 0.82), (0.34, 0.82)],
                    true,
                );
                stroke(
                    &mut content,
                    &[
                        (0.66, 0.34),
                        (0.66, 0.18),
                        (0.18, 0.18),
                        (0.18, 0.66),
                        (0.34, 0.66),
                    ],
                    false,
                );
            }
            IconName::Pin => {
                stroke(
                    &mut content,
                    &[
                        (0.34, 0.20),
                        (0.66, 0.20),
                        (0.58, 0.52),
                        (0.72, 0.62),
                        (0.28, 0.62),
                        (0.42, 0.52),
                    ],
                    true,
                );
                stroke(&mut content, &[(0.50, 0.62), (0.50, 0.86)], false);
            }
            IconName::Lock => {
                stroke(
                    &mut content,
                    &[(0.22, 0.46), (0.78, 0.46), (0.78, 0.84), (0.22, 0.84)],
                    true,
                );
                stroke(
                    &mut content,
                    &[
                        (0.34, 0.46),
                        (0.34, 0.30),
                        (0.50, 0.20),
                        (0.66, 0.30),
                        (0.66, 0.46),
                    ],
                    false,
                );
            }
            IconName::Unlock => {
                stroke(
                    &mut content,
                    &[(0.22, 0.46), (0.78, 0.46), (0.78, 0.84), (0.22, 0.84)],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.34, 0.46), (0.34, 0.28), (0.50, 0.18), (0.66, 0.26)],
                    false,
                );
            }
            IconName::Eye => {
                stroke(
                    &mut content,
                    &[
                        (0.14, 0.50),
                        (0.32, 0.28),
                        (0.68, 0.28),
                        (0.86, 0.50),
                        (0.68, 0.72),
                        (0.32, 0.72),
                    ],
                    true,
                );
                dot(&mut content, 0.50, 0.50, 0.11);
            }
            IconName::EyeOff => {
                stroke(&mut content, &[(0.18, 0.18), (0.82, 0.82)], false);
                stroke(
                    &mut content,
                    &[(0.14, 0.50), (0.34, 0.30), (0.66, 0.30), (0.86, 0.50)],
                    false,
                );
                stroke(
                    &mut content,
                    &[(0.14, 0.50), (0.34, 0.70), (0.66, 0.70), (0.86, 0.50)],
                    false,
                );
            }
            IconName::AlertTriangle => {
                stroke(
                    &mut content,
                    &[(0.50, 0.16), (0.86, 0.82), (0.14, 0.82)],
                    true,
                );
                stroke(&mut content, &[(0.50, 0.40), (0.50, 0.60)], false);
                dot(&mut content, 0.50, 0.71, 0.05);
            }
            IconName::Info => {
                circle(&mut content, 0.50, 0.50, 0.34, 18);
                stroke(&mut content, &[(0.50, 0.46), (0.50, 0.68)], false);
                dot(&mut content, 0.50, 0.33, 0.05);
            }
            IconName::CheckCircle => {
                circle(&mut content, 0.50, 0.50, 0.34, 18);
                stroke(
                    &mut content,
                    &[(0.34, 0.52), (0.46, 0.64), (0.68, 0.38)],
                    false,
                );
            }
            IconName::XCircle => {
                circle(&mut content, 0.50, 0.50, 0.34, 18);
                stroke(&mut content, &[(0.36, 0.36), (0.64, 0.64)], false);
                stroke(&mut content, &[(0.64, 0.36), (0.36, 0.64)], false);
            }
            IconName::Settings => {
                circle(&mut content, 0.50, 0.50, 0.16, 12);
                circle(&mut content, 0.50, 0.50, 0.32, 8);
            }
            IconName::Bell => {
                stroke(
                    &mut content,
                    &[
                        (0.24, 0.70),
                        (0.32, 0.34),
                        (0.50, 0.20),
                        (0.68, 0.34),
                        (0.76, 0.70),
                    ],
                    true,
                );
                dot(&mut content, 0.50, 0.82, 0.06);
            }
            IconName::Maximize => {
                stroke(
                    &mut content,
                    &[(0.20, 0.20), (0.80, 0.20), (0.80, 0.80), (0.20, 0.80)],
                    true,
                );
            }
            IconName::Minimize => {
                stroke(&mut content, &[(0.20, 0.74), (0.80, 0.74)], false);
            }
            IconName::ExternalLink => {
                stroke(
                    &mut content,
                    &[(0.54, 0.20), (0.82, 0.20), (0.82, 0.48)],
                    false,
                );
                stroke(&mut content, &[(0.46, 0.54), (0.82, 0.20)], false);
                stroke(
                    &mut content,
                    &[
                        (0.72, 0.58),
                        (0.72, 0.80),
                        (0.20, 0.80),
                        (0.20, 0.28),
                        (0.42, 0.28),
                    ],
                    false,
                );
            }
            IconName::MoreHorizontal => {
                dot(&mut content, 0.24, 0.50, 0.07);
                dot(&mut content, 0.50, 0.50, 0.07);
                dot(&mut content, 0.76, 0.50, 0.07);
            }
            IconName::MoreVertical => {
                dot(&mut content, 0.50, 0.24, 0.07);
                dot(&mut content, 0.50, 0.50, 0.07);
                dot(&mut content, 0.50, 0.76, 0.07);
            }
            IconName::Terminal => {
                stroke(
                    &mut content,
                    &[(0.18, 0.28), (0.44, 0.50), (0.18, 0.72)],
                    false,
                );
                stroke(&mut content, &[(0.48, 0.72), (0.82, 0.72)], false);
            }
            IconName::Sun => {
                circle(&mut content, 0.50, 0.50, 0.18, 12);
                stroke(&mut content, &[(0.50, 0.12), (0.50, 0.22)], false);
                stroke(&mut content, &[(0.50, 0.78), (0.50, 0.88)], false);
                stroke(&mut content, &[(0.12, 0.50), (0.22, 0.50)], false);
                stroke(&mut content, &[(0.78, 0.50), (0.88, 0.50)], false);
            }
            IconName::Moon => {
                stroke(
                    &mut content,
                    &[
                        (0.62, 0.18),
                        (0.42, 0.26),
                        (0.32, 0.46),
                        (0.38, 0.68),
                        (0.56, 0.80),
                        (0.78, 0.74),
                        (0.60, 0.64),
                        (0.52, 0.46),
                        (0.56, 0.28),
                    ],
                    true,
                );
            }
            IconName::VolumeOn => {
                stroke(
                    &mut content,
                    &[
                        (0.16, 0.40),
                        (0.32, 0.40),
                        (0.52, 0.22),
                        (0.52, 0.78),
                        (0.32, 0.60),
                        (0.16, 0.60),
                    ],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.66, 0.36), (0.72, 0.50), (0.66, 0.64)],
                    false,
                );
                stroke(
                    &mut content,
                    &[(0.78, 0.26), (0.86, 0.50), (0.78, 0.74)],
                    false,
                );
            }
            IconName::VolumeOff => {
                stroke(
                    &mut content,
                    &[
                        (0.16, 0.40),
                        (0.32, 0.40),
                        (0.52, 0.22),
                        (0.52, 0.78),
                        (0.32, 0.60),
                        (0.16, 0.60),
                    ],
                    true,
                );
                stroke(&mut content, &[(0.66, 0.36), (0.86, 0.64)], false);
                stroke(&mut content, &[(0.86, 0.36), (0.66, 0.64)], false);
            }
            IconName::Trash => {
                stroke(&mut content, &[(0.20, 0.28), (0.80, 0.28)], false);
                stroke(
                    &mut content,
                    &[(0.38, 0.28), (0.42, 0.16), (0.58, 0.16), (0.62, 0.28)],
                    false,
                );
                stroke(
                    &mut content,
                    &[(0.28, 0.28), (0.32, 0.84), (0.68, 0.84), (0.72, 0.28)],
                    false,
                );
                stroke(&mut content, &[(0.43, 0.42), (0.43, 0.72)], false);
                stroke(&mut content, &[(0.57, 0.42), (0.57, 0.72)], false);
            }
            IconName::Repeat => {
                stroke(
                    &mut content,
                    &[(0.22, 0.34), (0.76, 0.34), (0.64, 0.20)],
                    false,
                );
                stroke(
                    &mut content,
                    &[(0.78, 0.66), (0.24, 0.66), (0.36, 0.80)],
                    false,
                );
            }
            IconName::Play => {
                stroke(
                    &mut content,
                    &[(0.30, 0.20), (0.80, 0.50), (0.30, 0.80)],
                    true,
                );
            }
            IconName::Globe => {
                circle(&mut content, 0.50, 0.50, 0.34, 16);
                stroke(&mut content, &[(0.16, 0.50), (0.84, 0.50)], false);
                stroke(&mut content, &[(0.50, 0.16), (0.50, 0.84)], false);
            }
            IconName::Grid => {
                stroke(
                    &mut content,
                    &[(0.18, 0.18), (0.44, 0.18), (0.44, 0.44), (0.18, 0.44)],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.56, 0.18), (0.82, 0.18), (0.82, 0.44), (0.56, 0.44)],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.18, 0.56), (0.44, 0.56), (0.44, 0.82), (0.18, 0.82)],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.56, 0.56), (0.82, 0.56), (0.82, 0.82), (0.56, 0.82)],
                    true,
                );
            }
            IconName::Table => {
                stroke(
                    &mut content,
                    &[(0.16, 0.22), (0.84, 0.22), (0.84, 0.78), (0.16, 0.78)],
                    true,
                );
                stroke(&mut content, &[(0.16, 0.40), (0.84, 0.40)], false);
                stroke(&mut content, &[(0.16, 0.59), (0.84, 0.59)], false);
                stroke(&mut content, &[(0.44, 0.40), (0.44, 0.78)], false);
            }
            IconName::Layers => {
                stroke(
                    &mut content,
                    &[(0.50, 0.18), (0.84, 0.36), (0.50, 0.54), (0.16, 0.36)],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.16, 0.56), (0.50, 0.74), (0.84, 0.56)],
                    false,
                );
                stroke(
                    &mut content,
                    &[(0.16, 0.70), (0.50, 0.88), (0.84, 0.70)],
                    false,
                );
            }
            IconName::Wallet => {
                stroke(
                    &mut content,
                    &[(0.16, 0.28), (0.84, 0.28), (0.84, 0.76), (0.16, 0.76)],
                    true,
                );
                stroke(
                    &mut content,
                    &[(0.22, 0.28), (0.70, 0.18), (0.76, 0.28)],
                    false,
                );
                dot(&mut content, 0.68, 0.52, 0.06);
            }
            IconName::Calendar => {
                stroke(
                    &mut content,
                    &[(0.18, 0.26), (0.82, 0.26), (0.82, 0.82), (0.18, 0.82)],
                    true,
                );
                stroke(&mut content, &[(0.18, 0.44), (0.82, 0.44)], false);
                stroke(&mut content, &[(0.34, 0.16), (0.34, 0.32)], false);
                stroke(&mut content, &[(0.66, 0.16), (0.66, 0.32)], false);
            }
            IconName::Activity => {
                stroke(
                    &mut content,
                    &[
                        (0.12, 0.52),
                        (0.30, 0.52),
                        (0.42, 0.22),
                        (0.58, 0.78),
                        (0.70, 0.52),
                        (0.88, 0.52),
                    ],
                    false,
                );
            }
            IconName::Flame => {
                stroke(
                    &mut content,
                    &[
                        (0.50, 0.14),
                        (0.72, 0.44),
                        (0.76, 0.66),
                        (0.62, 0.84),
                        (0.38, 0.84),
                        (0.24, 0.66),
                        (0.30, 0.44),
                    ],
                    true,
                );
            }
            IconName::Compass => {
                circle(&mut content, 0.50, 0.50, 0.34, 16);
                stroke(
                    &mut content,
                    &[(0.64, 0.36), (0.54, 0.54), (0.36, 0.64), (0.46, 0.46)],
                    true,
                );
            }
            IconName::Clock => {
                circle(&mut content, 0.50, 0.50, 0.34, 16);
                stroke(
                    &mut content,
                    &[(0.50, 0.28), (0.50, 0.50), (0.68, 0.58)],
                    false,
                );
            }
            IconName::FilterOff => {
                stroke(
                    &mut content,
                    &[
                        (0.16, 0.22),
                        (0.84, 0.22),
                        (0.58, 0.52),
                        (0.58, 0.78),
                        (0.42, 0.70),
                        (0.42, 0.52),
                    ],
                    true,
                );
                stroke(&mut content, &[(0.20, 0.80), (0.80, 0.20)], false);
            }
            IconName::ArrowLeft => {
                stroke(&mut content, &[(0.78, 0.50), (0.22, 0.50)], false);
                stroke(
                    &mut content,
                    &[(0.44, 0.28), (0.22, 0.50), (0.44, 0.72)],
                    false,
                );
            }
            IconName::Link => {
                stroke(&mut content, &[(0.42, 0.58), (0.58, 0.42)], false);
                stroke(
                    &mut content,
                    &[(0.52, 0.32), (0.66, 0.18), (0.82, 0.34), (0.68, 0.48)],
                    false,
                );
                stroke(
                    &mut content,
                    &[(0.48, 0.68), (0.34, 0.82), (0.18, 0.66), (0.32, 0.52)],
                    false,
                );
            }
        }
        content
    }

    pub fn mount(&self, ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
        let col = self.color.unwrap_or(ctx.theme.palette.text_secondary);
        let chart = self.build_chart(col);
        ctx.mount_chart(
            parent,
            chart,
            LayoutStyle::default()
                .size(self.size, self.size)
                .flex_shrink(0.0),
        )
    }
}

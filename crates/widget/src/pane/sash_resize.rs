use i18n::locale::Locale;
use smol_str::SmolStr;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{LocalLayer, Window},
    controls::forms::{Kbd, KbdHandle},
    kit::context::UiContext,
    math::{LogicalEdges, LogicalPoint, LogicalSize, px},
    style::{InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextWrap},
    theme::{TextRole, blend_over},
    tree::NodeId,
};

use crate::{
    identity::SplitId,
    pane::workspace::SASH_THICKNESS_PX,
    persistence::{SplitOrientation, SplitRatio},
    services::LanguageState,
};

pub const SASH_SNAP_ENTER_PX: f32 = 8.0;
pub const SASH_SNAP_EXIT_PX: f32 = 12.0;
pub const SASH_MIN_STOP_GAP_RATIO: f32 = 0.05;

const SASH_INITIAL_MATCH_TOLERANCE_BPS: u16 = 5;
const SASH_OVERLAY_FADE_IN_S: f64 = 0.10;
const SASH_OVERLAY_FADE_OUT_S: f64 = 0.10;
const COMPACT_MIN_WIDTH_PX: f32 = 120.0;
const COMPACT_MIN_HEIGHT_PX: f32 = 84.0;

pub const PCT_LABELS: [&str; 101] = [
    "0%", "1%", "2%", "3%", "4%", "5%", "6%", "7%", "8%", "9%", "10%", "11%", "12%", "13%", "14%",
    "15%", "16%", "17%", "18%", "19%", "20%", "21%", "22%", "23%", "24%", "25%", "26%", "27%",
    "28%", "29%", "30%", "31%", "32%", "33%", "34%", "35%", "36%", "37%", "38%", "39%", "40%",
    "41%", "42%", "43%", "44%", "45%", "46%", "47%", "48%", "49%", "50%", "51%", "52%", "53%",
    "54%", "55%", "56%", "57%", "58%", "59%", "60%", "61%", "62%", "63%", "64%", "65%", "66%",
    "67%", "68%", "69%", "70%", "71%", "72%", "73%", "74%", "75%", "76%", "77%", "78%", "79%",
    "80%", "81%", "82%", "83%", "84%", "85%", "86%", "87%", "88%", "89%", "90%", "91%", "92%",
    "93%", "94%", "95%", "96%", "97%", "98%", "99%", "100%",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SashSnapStop {
    OneFifth,
    OneFourth,
    OneThird,
    Half,
    TwoThirds,
    ThreeFourths,
    FourFifths,
}

impl SashSnapStop {
    pub const ALL: [Self; 7] = [
        Self::OneFifth,
        Self::OneFourth,
        Self::OneThird,
        Self::Half,
        Self::TwoThirds,
        Self::ThreeFourths,
        Self::FourFifths,
    ];

    pub const fn ratio(self) -> SplitRatio {
        let bps = match self {
            Self::OneFifth => 2000,
            Self::OneFourth => 2500,
            Self::OneThird => 3333,
            Self::Half => 5000,
            Self::TwoThirds => 6667,
            Self::ThreeFourths => 7500,
            Self::FourFifths => 8000,
        };
        SplitRatio::from_bps_clamped(bps)
    }

    pub const fn head_fraction_label(self) -> &'static str {
        match self {
            Self::OneFifth => "1/5",
            Self::OneFourth => "1/4",
            Self::OneThird => "1/3",
            Self::Half => "1/2",
            Self::TwoThirds => "2/3",
            Self::ThreeFourths => "3/4",
            Self::FourFifths => "4/5",
        }
    }

    pub const fn tail_fraction_label(self) -> &'static str {
        match self {
            Self::OneFifth => "4/5",
            Self::OneFourth => "3/4",
            Self::OneThird => "2/3",
            Self::Half => "1/2",
            Self::TwoThirds => "1/3",
            Self::ThreeFourths => "1/4",
            Self::FourFifths => "1/5",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SashDragOutcome {
    pub ratio: SplitRatio,
    pub snapped_stop: Option<SashSnapStop>,
    pub snap_enabled: bool,
}

pub const fn ratio_percentages(ratio: SplitRatio) -> (u8, u8) {
    let raw = (ratio.bps() as u32 + 50) / 100;
    let head = if raw > 100 { 100 } else { raw as u8 };
    (head, 100 - head)
}

pub fn percentage_label(pct: u8) -> &'static str {
    PCT_LABELS[(pct as usize).min(100)]
}

const STOP_BPS: [u16; 7] = [2000, 2500, 3333, 5000, 6667, 7500, 8000];

#[derive(Clone, Debug)]
pub struct SashDragSession {
    pub split_id: SplitId,
    pub orientation: SplitOrientation,
    pub original_ratio: SplitRatio,
    pub start_pos: LogicalPoint,
    pub last_pos: LogicalPoint,
    pub container_width: f32,
    pub container_height: f32,
    pub container_extent: f32,
    pub head_min: f32,
    pub tail_min: f32,
    pub snapped_stop: Option<SashSnapStop>,
    pub snap_enabled: bool,
    orig_r: f32,
    inv_extent: f32,
    min_r: f32,
    max_r: f32,
    enter_bps: u16,
    exit_bps: u16,
    reachable_mask: u8,
}

impl SashDragSession {
    pub fn new(
        split_id: SplitId,
        orientation: SplitOrientation,
        original_ratio: SplitRatio,
        start_pos: LogicalPoint,
        container_size: LogicalSize,
        min_extents: (f32, f32),
        snap_enabled: bool,
    ) -> Self {
        let container_width = container_size.width.value().max(0.0);
        let container_height = container_size.height.value().max(0.0);
        let container_extent = match orientation {
            SplitOrientation::Horizontal => (container_width - SASH_THICKNESS_PX).max(0.0),
            SplitOrientation::Vertical => (container_height - SASH_THICKNESS_PX).max(0.0),
        };
        let (inv_extent, min_r, max_r, enter_bps, exit_bps, reachable_mask) =
            if container_extent > 1.0 {
                let inv = 1.0 / container_extent;
                let min_r = (min_extents.0 * inv).clamp(0.05, 0.48);
                let max_r = (1.0 - min_extents.1 * inv).clamp(0.52, 0.95);
                let min_bps = SplitRatio::clamped(min_r).bps();
                let max_bps = SplitRatio::clamped(max_r).bps();
                let min_gap_px = container_extent * SASH_MIN_STOP_GAP_RATIO;
                let enter_px = SASH_SNAP_ENTER_PX.min(min_gap_px * 0.35);
                let exit_px = SASH_SNAP_EXIT_PX.min(min_gap_px * 0.48).max(enter_px);
                let enter_bps = ((enter_px * 10_000.0) / container_extent + 1e-4)
                    .floor()
                    .clamp(0.0, 10_000.0) as u16;
                let exit_bps = ((exit_px * 10_000.0) / container_extent + 1e-4)
                    .floor()
                    .clamp(0.0, 10_000.0) as u16;
                let mut mask = 0u8;
                for (idx, &bps) in STOP_BPS.iter().enumerate() {
                    if bps >= min_bps && bps <= max_bps {
                        mask |= 1u8 << idx;
                    }
                }
                (inv, min_r, max_r, enter_bps, exit_bps, mask)
            } else {
                (0.0, 0.05, 0.95, 0, 0, 0)
            };
        let mut session = Self {
            split_id,
            orientation,
            original_ratio,
            start_pos,
            last_pos: start_pos,
            container_width,
            container_height,
            container_extent,
            head_min: min_extents.0,
            tail_min: min_extents.1,
            snapped_stop: None,
            snap_enabled,
            orig_r: original_ratio.get(),
            inv_extent,
            min_r,
            max_r,
            enter_bps,
            exit_bps,
            reachable_mask,
        };
        if snap_enabled && session.container_extent > 1.0 {
            let orig_bps = original_ratio.bps();
            let mut best: Option<(SashSnapStop, u16)> = None;
            for (idx, &bps) in STOP_BPS.iter().enumerate() {
                if (reachable_mask & (1u8 << idx)) != 0 {
                    let diff = bps.abs_diff(orig_bps);
                    if diff <= SASH_INITIAL_MATCH_TOLERANCE_BPS
                        && best.is_none_or(|(_, best_diff)| diff < best_diff)
                    {
                        best = Some((SashSnapStop::ALL[idx], diff));
                    }
                }
            }
            session.snapped_stop = best.map(|(stop, _)| stop);
        }
        session
    }

    pub fn effective_snap_thresholds(&self) -> (f32, f32) {
        let min_gap_px = self.container_extent.max(0.0) * SASH_MIN_STOP_GAP_RATIO;
        let enter_px = SASH_SNAP_ENTER_PX.min(min_gap_px * 0.35);
        let exit_px = SASH_SNAP_EXIT_PX.min(min_gap_px * 0.48).max(enter_px);
        (enter_px, exit_px)
    }

    #[inline]
    pub fn solve(&mut self, current_pos: LogicalPoint, snap_enabled: bool) -> SashDragOutcome {
        self.last_pos = current_pos;
        self.snap_enabled = snap_enabled;
        if self.container_extent <= 1.0 {
            self.snapped_stop = None;
            return SashDragOutcome {
                ratio: self.original_ratio,
                snapped_stop: None,
                snap_enabled,
            };
        }
        let delta = match self.orientation {
            SplitOrientation::Horizontal => current_pos.x.value() - self.start_pos.x.value(),
            SplitOrientation::Vertical => current_pos.y.value() - self.start_pos.y.value(),
        };
        let raw = if delta.is_finite() {
            (self.orig_r + delta * self.inv_extent).clamp(self.min_r, self.max_r)
        } else {
            self.orig_r.clamp(self.min_r, self.max_r)
        };
        let raw_bps =
            ((raw * 10_000.0 + 0.5) as u16).clamp(SplitRatio::MIN_BPS, SplitRatio::MAX_BPS);
        if !snap_enabled {
            self.snapped_stop = None;
            return SashDragOutcome {
                ratio: SplitRatio::from_bps_clamped(raw_bps),
                snapped_stop: None,
                snap_enabled: false,
            };
        }

        let mask = self.reachable_mask;
        if let Some(cur) = self.snapped_stop {
            let idx = cur as usize;
            if (mask & (1u8 << idx)) != 0 && raw_bps.abs_diff(STOP_BPS[idx]) <= self.exit_bps {
                return SashDragOutcome {
                    ratio: cur.ratio(),
                    snapped_stop: Some(cur),
                    snap_enabled: true,
                };
            }
        }

        for (idx, &bps) in STOP_BPS.iter().enumerate() {
            if (mask & (1u8 << idx)) != 0 && raw_bps.abs_diff(bps) <= self.enter_bps {
                let stop = SashSnapStop::ALL[idx];
                self.snapped_stop = Some(stop);
                return SashDragOutcome {
                    ratio: stop.ratio(),
                    snapped_stop: Some(stop),
                    snap_enabled: true,
                };
            }
        }

        self.snapped_stop = None;
        SashDragOutcome {
            ratio: SplitRatio::from_bps_clamped(raw_bps),
            snapped_stop: None,
            snap_enabled: true,
        }
    }

    pub fn resolve_for_modifiers(&mut self, snap_enabled: bool) -> SashDragOutcome {
        self.solve(self.last_pos, snap_enabled)
    }

    pub fn side_sizes(&self, ratio: SplitRatio) -> (LogicalSize, LogicalSize) {
        let r = ratio.get();
        match self.orientation {
            SplitOrientation::Horizontal => {
                let avail = (self.container_width - SASH_THICKNESS_PX).max(0.0);
                let head_w = avail * r;
                let tail_w = (avail - head_w).max(0.0);
                (
                    LogicalSize::new(px(head_w), px(self.container_height)),
                    LogicalSize::new(px(tail_w), px(self.container_height)),
                )
            }
            SplitOrientation::Vertical => {
                let avail = (self.container_height - SASH_THICKNESS_PX).max(0.0);
                let head_h = avail * r;
                let tail_h = (avail - head_h).max(0.0);
                (
                    LogicalSize::new(px(self.container_width), px(head_h)),
                    LogicalSize::new(px(self.container_width), px(tail_h)),
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayPhase {
    Hidden,
    Active,
    FadingOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SashResizeOverlayNodes {
    pub head_root: NodeId,
    pub head_top_spacer: NodeId,
    pub head_pct_text: NodeId,
    pub head_frac_text: NodeId,
    pub tail_root: NodeId,
    pub tail_top_spacer: NodeId,
    pub tail_pct_text: NodeId,
    pub tail_frac_text: NodeId,
    pub hint_wrapper: NodeId,
    pub hint_pill: NodeId,
    pub hint_kbd: NodeId,
    pub hint_kbd_label: NodeId,
    pub hint_label: NodeId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SashResizeStateSnapshot {
    pub phase: OverlayPhase,
    pub split_id: Option<SplitId>,
    pub ratio: Option<SplitRatio>,
    pub snapped_stop: Option<SashSnapStop>,
    pub snap_enabled: bool,
    pub head_pct: Option<u8>,
    pub tail_pct: Option<u8>,
    pub head_compact: bool,
    pub tail_compact: bool,
    pub head_opacity: f32,
    pub tail_opacity: f32,
    pub hint_opacity: f32,
}

struct SideOverlayNodes {
    root: NodeId,
    top_spacer: NodeId,
    pct_text: NodeId,
    frac_text: NodeId,
    last_pct: Option<u8>,
    last_frac: Option<&'static str>,
    last_snapped: Option<bool>,
    last_compact: Option<bool>,
}

impl SideOverlayNodes {
    fn mount(ctx: &mut UiContext<'_>, hidden_park: NodeId) -> Self {
        let p = ctx.theme.palette;
        let root = ctx.mount_box(
            hidden_park,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .fill()
                .column()
                .align_center()
                .justify_center()
                .overflow_hidden(),
            side_overlay_visual(ctx, false),
        );
        ctx.set_local_layer(root, LocalLayer::Overlay);
        ctx.window.set_pointer_transparent(root, true);
        let _ = ctx.window.set_inherited_patch(
            root,
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                ..Default::default()
            },
        );
        ctx.window
            .set_motion_scalar(root, PropertyKind::Opacity, 0.0);

        let top_spacer = ctx.mount_box(
            root,
            LayoutStyle::default().height(px(18.0)),
            VisualStyle::default(),
        );
        ctx.window.set_pointer_transparent(top_spacer, true);

        let pct_style = ctx
            .theme
            .text_style(TextRole::DisplayStage, p.text_primary)
            .with_align(TextAlign::Center)
            .with_wrap(TextWrap::NoWrap);
        let pct_text = ctx.mount_text_styled(
            root,
            SmolStr::new_static(""),
            pct_style,
            LayoutStyle::default().width_percent(1.0).height(px(38.0)),
        );
        ctx.window.set_pointer_transparent(pct_text, true);

        let frac_style = ctx
            .theme
            .text_style(TextRole::ControlLabel, p.accent.with_opacity(0.88))
            .tabular()
            .with_align(TextAlign::Center)
            .with_wrap(TextWrap::NoWrap);
        let frac_text = ctx.mount_text_styled(
            root,
            SmolStr::new_static(""),
            frac_style,
            LayoutStyle::default().width_percent(1.0).height(px(18.0)),
        );
        ctx.window.set_pointer_transparent(frac_text, true);

        Self {
            root,
            top_spacer,
            pct_text,
            frac_text,
            last_pct: None,
            last_frac: None,
            last_snapped: None,
            last_compact: Some(false),
        }
    }

    fn sync(
        &mut self,
        ctx: &mut UiContext<'_>,
        pct: u8,
        frac_label: &'static str,
        snapped: bool,
        size: LogicalSize,
    ) {
        let p = ctx.theme.palette;
        let compact = size.width.value() < COMPACT_MIN_WIDTH_PX
            || size.height.value() < COMPACT_MIN_HEIGHT_PX;
        let pct_color = if snapped { p.accent } else { p.text_primary };

        if self.last_pct != Some(pct) {
            self.last_pct = Some(pct);
            ctx.window
                .set_text_paint_only(self.pct_text, SmolStr::new_static(percentage_label(pct)));
        }

        if self.last_compact != Some(compact) {
            self.last_compact = Some(compact);
            let (spacer_layout, pct_layout, frac_layout, role) = if compact {
                (
                    LayoutStyle::default().display_none(),
                    LayoutStyle::default().width_percent(1.0).height(px(24.0)),
                    LayoutStyle::default().display_none(),
                    TextRole::DisplayKpi,
                )
            } else {
                (
                    LayoutStyle::default().height(px(18.0)),
                    LayoutStyle::default().width_percent(1.0).height(px(38.0)),
                    LayoutStyle::default().width_percent(1.0).height(px(18.0)),
                    TextRole::DisplayStage,
                )
            };
            let _ = ctx.window.set_layout_style(self.top_spacer, spacer_layout);
            let _ = ctx.window.set_layout_style(self.pct_text, pct_layout);
            let _ = ctx.window.set_layout_style(self.frac_text, frac_layout);
            let style = ctx
                .theme
                .text_style(role, pct_color)
                .with_align(TextAlign::Center)
                .with_wrap(TextWrap::NoWrap);
            if let Some(mut content) = ctx.window.text_content(self.pct_text).cloned() {
                content.style_override = Some(style);
                content.version = content.version.wrapping_add(1);
                ctx.window.set_text_content(self.pct_text, content);
            }
        }

        if self.last_snapped != Some(snapped) {
            self.last_snapped = Some(snapped);
            ctx.set_visual_style(self.root, side_overlay_visual(ctx, snapped));
            ctx.window.set_text_color(self.pct_text, pct_color);
            ctx.window
                .set_text_color(self.frac_text, p.accent.with_opacity(0.88));
        }

        if self.last_frac != Some(frac_label) {
            self.last_frac = Some(frac_label);
            ctx.window
                .set_text_paint_only(self.frac_text, SmolStr::new_static(frac_label));
        }
    }

    fn refresh_theme(&self, ctx: &mut UiContext<'_>) {
        let p = ctx.theme.palette;
        let snapped = self.last_snapped.unwrap_or(false);
        let compact = self.last_compact.unwrap_or(false);
        let pct_color = if snapped { p.accent } else { p.text_primary };
        let role = if compact {
            TextRole::DisplayKpi
        } else {
            TextRole::DisplayStage
        };
        ctx.set_visual_style(self.root, side_overlay_visual(ctx, snapped));
        if let Some(mut content) = ctx.window.text_content(self.pct_text).cloned() {
            content.style_override = Some(
                ctx.theme
                    .text_style(role, pct_color)
                    .with_align(TextAlign::Center)
                    .with_wrap(TextWrap::NoWrap),
            );
            content.version = content.version.wrapping_add(1);
            ctx.window.set_text_content(self.pct_text, content);
        }
        if let Some(mut content) = ctx.window.text_content(self.frac_text).cloned() {
            content.style_override = Some(
                ctx.theme
                    .text_style(TextRole::ControlLabel, p.accent.with_opacity(0.88))
                    .tabular()
                    .with_align(TextAlign::Center)
                    .with_wrap(TextWrap::NoWrap),
            );
            content.version = content.version.wrapping_add(1);
            ctx.window.set_text_content(self.frac_text, content);
        }
    }
}

fn side_overlay_visual(ctx: &UiContext<'_>, snapped: bool) -> VisualStyle {
    let p = ctx.theme.palette;
    let radius = ctx.theme.radius.base;
    if snapped {
        VisualStyle::default()
            .with_background(blend_over(
                p.accent.with_opacity(0.14),
                p.scrim.with_opacity(0.38),
            ))
            .with_border(px(1.5), p.accent.with_opacity(0.82))
            .with_radius(radius)
    } else {
        VisualStyle::default()
            .with_background(blend_over(
                p.accent.with_opacity(0.08),
                p.scrim.with_opacity(0.36),
            ))
            .with_border(px(1.0), p.accent_border)
            .with_radius(radius)
    }
}

fn hint_pill_visual(ctx: &UiContext<'_>) -> VisualStyle {
    let p = ctx.theme.palette;
    VisualStyle::default()
        .with_background(p.glass_floating)
        .with_radius(ctx.theme.radius.base)
        .with_shadow(p.shadow_tooltip)
}

struct HintHudNodes {
    wrapper: NodeId,
    pill: NodeId,
    kbd: KbdHandle,
    label: NodeId,
    last_snap_enabled: Option<bool>,
    last_locale: Option<Locale>,
}

impl HintHudNodes {
    fn mount(ctx: &mut UiContext<'_>, hidden_park: NodeId, lang: &LanguageState) -> Self {
        let (p, sp) = (ctx.theme.palette, ctx.theme.spacing);
        let wrapper = ctx.mount_box(
            hidden_park,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .fill()
                .column()
                .justify_end()
                .align_center()
                .padding(LogicalEdges::new(px(0.0), px(0.0), px(0.0), sp.md)),
            VisualStyle::default(),
        );
        ctx.set_local_layer(wrapper, LocalLayer::Hud);
        ctx.window.set_pointer_transparent(wrapper, true);
        let _ = ctx.window.set_inherited_patch(
            wrapper,
            InheritedPatch {
                pointer_events: InheritValue::Value(false),
                ..Default::default()
            },
        );
        ctx.window
            .set_motion_scalar(wrapper, PropertyKind::Opacity, 0.0);

        let pill = ctx.mount_box(
            wrapper,
            LayoutStyle::default()
                .row()
                .height(px(28.0))
                .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                .gap(sp.xs, px(0.0))
                .align_center(),
            hint_pill_visual(ctx),
        );
        ctx.window.set_pointer_transparent(pill, true);

        let kbd = Kbd::new("Shift").mount_handle(ctx, pill);
        ctx.window.set_pointer_transparent(kbd.node(), true);
        ctx.window.set_pointer_transparent(kbd.label_node(), true);

        let label = ctx.mount_text(
            pill,
            lang.text("window.pane.sash_snap_hint"),
            TextRole::CompactLabel,
            p.text_secondary,
            LayoutStyle::default(),
        );
        ctx.window.set_pointer_transparent(label, true);

        Self {
            wrapper,
            pill,
            kbd,
            label,
            last_snap_enabled: Some(false),
            last_locale: Some(lang.current()),
        }
    }

    fn sync(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState, snap_enabled: bool) {
        let locale = lang.current();
        if self.last_snap_enabled == Some(snap_enabled) && self.last_locale == Some(locale) {
            return;
        }
        let p = ctx.theme.palette;
        self.kbd.set_active(ctx.window, snap_enabled, &ctx.theme);
        let (key, color) = if snap_enabled {
            ("window.pane.sash_snap_active", p.accent)
        } else {
            ("window.pane.sash_snap_hint", p.text_secondary)
        };
        let _ = ctx.window.set_text(self.label, lang.text(key));
        ctx.window.set_text_color(self.label, color);
        self.last_snap_enabled = Some(snap_enabled);
        self.last_locale = Some(locale);
    }

    fn refresh_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        let p = ctx.theme.palette;
        let snap_enabled = self.last_snap_enabled.unwrap_or(false);
        ctx.set_visual_style(self.pill, hint_pill_visual(ctx));
        self.kbd.refresh_theme(ctx.window, &ctx.theme);
        let (key, color) = if snap_enabled {
            ("window.pane.sash_snap_active", p.accent)
        } else {
            ("window.pane.sash_snap_hint", p.text_secondary)
        };
        let _ = ctx.window.set_text(self.label, lang.text(key));
        if let Some(mut content) = ctx.window.text_content(self.label).cloned() {
            content.style_override = Some(ctx.theme.text_style(TextRole::CompactLabel, color));
            content.version = content.version.wrapping_add(1);
            ctx.window.set_text_content(self.label, content);
        }
        self.last_locale = Some(lang.current());
    }
}

pub struct SashResizeOverlay {
    stage_root: NodeId,
    head: SideOverlayNodes,
    tail: SideOverlayNodes,
    hint: HintHudNodes,
    phase: OverlayPhase,
    split_id: Option<SplitId>,
    last_ratio: Option<SplitRatio>,
    last_snapped_stop: Option<SashSnapStop>,
    last_snap_enabled: Option<bool>,
}

impl SashResizeOverlay {
    pub fn mount(
        ctx: &mut UiContext<'_>,
        stage_root: NodeId,
        hidden_park: NodeId,
        lang: &LanguageState,
    ) -> Self {
        Self {
            stage_root,
            head: SideOverlayNodes::mount(ctx, hidden_park),
            tail: SideOverlayNodes::mount(ctx, hidden_park),
            hint: HintHudNodes::mount(ctx, hidden_park, lang),
            phase: OverlayPhase::Hidden,
            split_id: None,
            last_ratio: None,
            last_snapped_stop: None,
            last_snap_enabled: None,
        }
    }

    pub fn activate(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        split_id: SplitId,
        slots: (NodeId, NodeId),
        outcome: SashDragOutcome,
        side_sizes: (LogicalSize, LogicalSize),
    ) {
        let (head_slot, tail_slot) = slots;
        self.split_id = Some(split_id);
        self.last_ratio = Some(outcome.ratio);
        self.last_snapped_stop = outcome.snapped_stop;
        self.last_snap_enabled = Some(outcome.snap_enabled);
        self.phase = OverlayPhase::Active;

        if ctx.window.parent(self.head.root) != Some(head_slot) {
            let _ = ctx.window.reparent(self.head.root, head_slot);
        }
        if ctx.window.parent(self.tail.root) != Some(tail_slot) {
            let _ = ctx.window.reparent(self.tail.root, tail_slot);
        }
        if ctx.window.parent(self.hint.wrapper) != Some(self.stage_root) {
            let _ = ctx.window.reparent(self.hint.wrapper, self.stage_root);
        }

        self.sync_content(ctx, lang, outcome, side_sizes);

        for node in [self.head.root, self.tail.root, self.hint.wrapper] {
            if ctx.window.reduce_motion() {
                ctx.window.cancel_node_animations(node);
                ctx.window
                    .set_motion_scalar(node, PropertyKind::Opacity, 1.0);
            } else {
                let cur = ctx.window.node_motion(node).opacity.unwrap_or(0.0);
                ctx.window.animate_scalar(
                    Some(node),
                    PropertyKind::Opacity,
                    cur,
                    1.0,
                    TransitionCurve::Timed {
                        duration_s: SASH_OVERLAY_FADE_IN_S,
                        easing: Easing::EaseOut,
                        repeat: RepeatMode::Once,
                    },
                    0.0,
                );
            }
        }
    }

    pub fn update(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        outcome: SashDragOutcome,
        side_sizes: (LogicalSize, LogicalSize),
    ) {
        if self.phase == OverlayPhase::Hidden {
            return;
        }
        self.last_ratio = Some(outcome.ratio);
        self.last_snapped_stop = outcome.snapped_stop;
        self.last_snap_enabled = Some(outcome.snap_enabled);
        self.sync_content(ctx, lang, outcome, side_sizes);
    }

    fn sync_content(
        &mut self,
        ctx: &mut UiContext<'_>,
        lang: &LanguageState,
        outcome: SashDragOutcome,
        side_sizes: (LogicalSize, LogicalSize),
    ) {
        let (head_pct, tail_pct) = ratio_percentages(outcome.ratio);
        let snapped = outcome.snapped_stop.is_some();
        let (head_frac, tail_frac) = match outcome.snapped_stop {
            Some(stop) => (stop.head_fraction_label(), stop.tail_fraction_label()),
            None => ("", ""),
        };
        self.head
            .sync(ctx, head_pct, head_frac, snapped, side_sizes.0);
        self.tail
            .sync(ctx, tail_pct, tail_frac, snapped, side_sizes.1);
        self.hint.sync(ctx, lang, outcome.snap_enabled);
    }

    pub fn begin_fade_out(&mut self, window: &mut Window, hidden_park: NodeId) {
        if self.phase == OverlayPhase::Hidden {
            return;
        }
        if window.reduce_motion() {
            self.deactivate_immediate(window, hidden_park);
            return;
        }
        self.phase = OverlayPhase::FadingOut;
        for node in [self.head.root, self.tail.root, self.hint.wrapper] {
            let cur = window.node_motion(node).opacity.unwrap_or(1.0);
            window.animate_scalar(
                Some(node),
                PropertyKind::Opacity,
                cur,
                0.0,
                TransitionCurve::Timed {
                    duration_s: SASH_OVERLAY_FADE_OUT_S,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
    }

    pub fn tick(&mut self, window: &mut Window, hidden_park: NodeId) {
        if self.phase != OverlayPhase::FadingOut {
            return;
        }
        let still_animating = !window.reduce_motion()
            && (window.has_active_animations_for(self.head.root)
                || window.has_active_animations_for(self.tail.root)
                || window.has_active_animations_for(self.hint.wrapper));
        if !still_animating {
            self.deactivate_immediate(window, hidden_park);
        }
    }

    pub fn deactivate_immediate(&mut self, window: &mut Window, hidden_park: NodeId) {
        let park_alive = window.is_alive(hidden_park);
        for node in [self.head.root, self.tail.root, self.hint.wrapper] {
            window.cancel_node_animations(node);
            window.set_motion_scalar(node, PropertyKind::Opacity, 0.0);
            if park_alive && window.parent(node) != Some(hidden_park) {
                let _ = window.reparent(node, hidden_park);
            }
        }
        self.phase = OverlayPhase::Hidden;
        self.split_id = None;
        self.last_ratio = None;
        self.last_snapped_stop = None;
        self.last_snap_enabled = None;
    }

    pub fn park_before_split_dom_rebuild(
        &mut self,
        window: &mut Window,
        hidden_park: NodeId,
    ) -> Option<SplitId> {
        if self.phase == OverlayPhase::Hidden {
            return None;
        }
        if window.is_alive(hidden_park) {
            for node in [self.head.root, self.tail.root] {
                if window.parent(node) != Some(hidden_park) {
                    let _ = window.reparent(node, hidden_park);
                }
            }
        }
        self.split_id
    }

    pub fn reattach_after_split_dom_rebuild(
        &mut self,
        window: &mut Window,
        head_slot: NodeId,
        tail_slot: NodeId,
    ) {
        if self.phase == OverlayPhase::Hidden {
            return;
        }
        if window.parent(self.head.root) != Some(head_slot) {
            let _ = window.reparent(self.head.root, head_slot);
        }
        if window.parent(self.tail.root) != Some(tail_slot) {
            let _ = window.reparent(self.tail.root, tail_slot);
        }
    }

    pub fn handle_split_removed(
        &mut self,
        window: &mut Window,
        hidden_park: NodeId,
        split_id: SplitId,
    ) {
        if self.split_id == Some(split_id) {
            self.deactivate_immediate(window, hidden_park);
        }
    }

    pub fn refresh_theme_or_locale(&mut self, ctx: &mut UiContext<'_>, lang: &LanguageState) {
        self.head.refresh_theme(ctx);
        self.tail.refresh_theme(ctx);
        self.hint.refresh_theme_or_locale(ctx, lang);
    }

    pub fn is_animating(&self, window: &Window) -> bool {
        match self.phase {
            OverlayPhase::Hidden => false,
            OverlayPhase::FadingOut => true,
            OverlayPhase::Active => {
                window.has_active_animations_for(self.head.root)
                    || window.has_active_animations_for(self.tail.root)
                    || window.has_active_animations_for(self.hint.wrapper)
            }
        }
    }

    pub const fn nodes(&self) -> SashResizeOverlayNodes {
        SashResizeOverlayNodes {
            head_root: self.head.root,
            head_top_spacer: self.head.top_spacer,
            head_pct_text: self.head.pct_text,
            head_frac_text: self.head.frac_text,
            tail_root: self.tail.root,
            tail_top_spacer: self.tail.top_spacer,
            tail_pct_text: self.tail.pct_text,
            tail_frac_text: self.tail.frac_text,
            hint_wrapper: self.hint.wrapper,
            hint_pill: self.hint.pill,
            hint_kbd: self.hint.kbd.node(),
            hint_kbd_label: self.hint.kbd.label_node(),
            hint_label: self.hint.label,
        }
    }

    pub fn snapshot(&self, window: &Window) -> SashResizeStateSnapshot {
        let active = self.phase != OverlayPhase::Hidden;
        SashResizeStateSnapshot {
            phase: self.phase,
            split_id: self.split_id,
            ratio: self.last_ratio,
            snapped_stop: self.last_snapped_stop,
            snap_enabled: self.last_snap_enabled.unwrap_or(false),
            head_pct: if active { self.head.last_pct } else { None },
            tail_pct: if active { self.tail.last_pct } else { None },
            head_compact: active && self.head.last_compact.unwrap_or(false),
            tail_compact: active && self.tail.last_compact.unwrap_or(false),
            head_opacity: window.node_motion(self.head.root).opacity.unwrap_or(0.0),
            tail_opacity: window.node_motion(self.tail.root).opacity.unwrap_or(0.0),
            hint_opacity: window.node_motion(self.hint.wrapper).opacity.unwrap_or(0.0),
        }
    }
}

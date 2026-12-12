use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui::{
    app::Window,
    color::Color,
    controls::{
        button::{Button, ButtonTone, IconButton},
        input::TextInput,
        toggle::{CheckState, Checkbox},
    },
    event::PointerButton,
    interaction::{EventPhase, PopupId, PopupKind, Propagation, RoutedEvent},
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::{OverlayDirection, OverlayTransition, attach_row_motion, wire_click_handler},
        surface::GlassOverlay,
    },
    math::{LogicalEdges, px},
    style::{Cursor, LayoutStyle, VisualStyle},
    text::shaper::{TextOverflow, TextWrap},
    theme::{ControlSize, TextRole, Theme},
    tree::{FocusPolicy, NodeId, ScrollAxes},
};
use widget::prelude::LanguageState;

use crate::{
    config::{
        CandlestickIndicatorConfig, INDICATOR_PALETTE_LEN, IndicatorKind, IndicatorLineConfig,
        MAX_INDICATOR_LINES, PERIOD_MAX, PERIOD_MIN, clamp_period,
    },
    scene::indicator_color,
};

#[derive(Clone, Debug)]
pub enum IndicatorModalAction {
    SearchChanged(SmolStr),
    SelectKind(IndicatorKind),
    SetEnabled(IndicatorKind, bool),
    SetLinePeriod {
        kind: IndicatorKind,
        index: usize,
        period: u16,
        rebuild_detail: bool,
    },
    SetLineColor {
        kind: IndicatorKind,
        index: usize,
        color_index: u8,
    },
    AddLine(IndicatorKind),
    RemoveLine {
        kind: IndicatorKind,
        index: usize,
    },
    SetMacdShort {
        period: u16,
        rebuild_detail: bool,
    },
    SetMacdLong {
        period: u16,
        rebuild_detail: bool,
    },
    SetMacdSignal {
        period: u16,
        rebuild_detail: bool,
    },
    SetMacdDif(bool),
    SetMacdDea(bool),
    SetKdjPeriod {
        period: u16,
        rebuild_detail: bool,
    },
    SetKdjSmoothing1 {
        period: u16,
        rebuild_detail: bool,
    },
    SetKdjSmoothing2 {
        period: u16,
        rebuild_detail: bool,
    },
    SetKdjK(bool),
    SetKdjD(bool),
    SetKdjJ(bool),
    ResetDefaults(IndicatorKind),
    PeriodInvalid(bool),
    Dismiss,
}

#[derive(Clone, Debug)]
pub struct IndicatorModal {
    pub scrim: NodeId,
    pub modal: NodeId,
    pub popup_id: PopupId,
    pub list_slot: NodeId,
    pub detail_slot: NodeId,
    pub error_node: Option<NodeId>,
    pub selected: IndicatorKind,
    pub search_query: SmolStr,
}

impl IndicatorModal {
    pub fn open(
        ctx: &mut UiContext<'_>,
        config: &CandlestickIndicatorConfig,
        lang: &LanguageState,
        initial_selected: IndicatorKind,
        actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
    ) -> Self {
        let p = ctx.theme.palette;
        let vp = ctx.window.viewport();
        let modal_w = (vp.width.0 - 48.0).clamp(400.0, 580.0);
        let modal_h = (vp.height.0 - 48.0).clamp(320.0, 420.0);
        let root = ctx.window.root();

        let scrim = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_all(px(0.0))
                .align_center()
                .justify_center(),
            VisualStyle::default().with_background(p.scrim),
        );
        ctx.set_z_index(scrim, 220);

        let modal = GlassOverlay::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .size(px(modal_w), px(modal_h))
                    .overflow_hidden(),
            )
            .z_index(221)
            .mount(ctx, scrim);

        OverlayTransition::animate_scrim_enter(ctx, scrim);
        OverlayTransition::animate_enter(ctx, modal, OverlayDirection::Center);
        ctx.set_a11y(
            modal,
            accesskit::Role::Dialog,
            lang.text("widget.candlestick.indicator.settings"),
            None,
        );
        ctx.set_a11y_modal(modal, true);
        ctx.set_popup_root(modal, true);
        ctx.window.set_focus_trap(Some(modal));

        let scrim_act = Rc::clone(&actions);
        ctx.window
            .on_event(scrim, EventPhase::Target, move |ev, _| {
                if let RoutedEvent::PointerDown {
                    button: PointerButton::Primary,
                    ..
                } = ev.event
                {
                    scrim_act.borrow_mut().push(IndicatorModalAction::Dismiss);
                    return Propagation::Stop;
                }
                Propagation::Continue
            });

        let header = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(40.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(14.0), px(0.0)))
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            header,
            lang.text("widget.candlestick.indicator.settings"),
            TextRole::Heading,
            p.text_primary,
            LayoutStyle::default(),
        );
        let close_act = Rc::clone(&actions);
        IconButton::new(IconName::Close, lang.text("common.close"))
            .size(ControlSize::Sm)
            .mount_with(ctx, header, move || {
                close_act.borrow_mut().push(IndicatorModalAction::Dismiss);
            });

        ctx.mount_box(
            modal,
            LayoutStyle::default()
                .width_percent(1.0)
                .height(px(1.0))
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let split = ctx.mount_box(
            modal,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let left_col = ctx.mount_box(
            split,
            LayoutStyle::default()
                .column()
                .width(px(196.0))
                .height_percent(1.0)
                .flex_shrink(0.0)
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );

        let search_act = Rc::clone(&actions);
        let _ = TextInput::new("")
            .size(ControlSize::Sm)
            .leading_icon(IconName::Search)
            .placeholder(lang.text("widget.candlestick.indicator.search_placeholder"))
            .a11y_label(lang.text("widget.candlestick.indicator.search_placeholder"))
            .mount_with(
                ctx,
                left_col,
                move |q| {
                    search_act
                        .borrow_mut()
                        .push(IndicatorModalAction::SearchChanged(q));
                },
                |_| {},
            );

        let list_slot = ctx.mount_box(
            left_col,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .width_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .gap(px(0.0), px(3.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.enable_scroll(list_slot, ScrollAxes::Vertical);

        ctx.mount_box(
            split,
            LayoutStyle::default()
                .width(px(1.0))
                .height_percent(1.0)
                .flex_shrink(0.0),
            VisualStyle::default().with_background(p.divider),
        );

        let detail_slot = ctx.mount_box(
            split,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_size(px(0.0), px(0.0))
                .padding(LogicalEdges::all(px(14.0)))
                .gap(px(0.0), px(10.0))
                .overflow_hidden(),
            VisualStyle::default(),
        );
        ctx.enable_scroll(detail_slot, ScrollAxes::Vertical);

        let dismiss_act = Rc::clone(&actions);
        let popup_id = ctx.window.open_popup(
            modal,
            PopupKind::Modal { dismissible: true },
            None,
            Some(Box::new(move |_, _| {
                dismiss_act.borrow_mut().push(IndicatorModalAction::Dismiss);
            })),
        );

        let mut instance = Self {
            scrim,
            modal,
            popup_id,
            list_slot,
            detail_slot,
            error_node: None,
            selected: initial_selected,
            search_query: SmolStr::new_static(""),
        };
        instance.refresh_list(ctx, config, lang, Rc::clone(&actions));
        instance.refresh_detail(ctx, config, lang, actions);
        instance
    }

    pub fn dismiss(self, window: &mut Window, theme: &Theme, discard_popup: bool) {
        if window.active_focus_trap() == Some(self.modal) {
            window.set_focus_trap(None);
        }
        if discard_popup {
            window.discard_popup(self.popup_id);
        }
        OverlayTransition::animate_scrim_exit_and_remove(
            window,
            self.scrim,
            Some(self.modal),
            theme,
            OverlayDirection::Center,
        );
    }

    pub fn refresh_list(
        &mut self,
        ctx: &mut UiContext<'_>,
        config: &CandlestickIndicatorConfig,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
    ) {
        if !ctx.window.is_alive(self.list_slot) {
            return;
        }
        ctx.clear_children(self.list_slot);
        let query = self.search_query.trim().to_ascii_lowercase();
        let p = ctx.theme.palette;

        let main_matches: Vec<IndicatorKind> = IndicatorKind::MAIN_OVERLAYS
            .iter()
            .copied()
            .filter(|&k| matches_indicator(k, &query, lang))
            .collect();
        let sub_matches: Vec<IndicatorKind> = IndicatorKind::SUB_PLOTS
            .iter()
            .copied()
            .filter(|&k| matches_indicator(k, &query, lang))
            .collect();

        if main_matches.is_empty() && sub_matches.is_empty() {
            ctx.mount_text(
                self.list_slot,
                lang.text("widget.candlestick.indicator.no_matches"),
                TextRole::Meta,
                p.text_muted,
                LayoutStyle::default().padding(LogicalEdges::all(px(6.0))),
            );
            return;
        }

        if !main_matches.is_empty() {
            ctx.mount_text(
                self.list_slot,
                lang.text("widget.candlestick.indicator.main"),
                TextRole::Micro,
                p.text_muted,
                LayoutStyle::default().padding(LogicalEdges::xy(px(6.0), px(2.0))),
            );
            for kind in main_matches {
                self.mount_indicator_row(
                    ctx,
                    kind,
                    config.is_enabled(kind),
                    lang,
                    Rc::clone(&actions),
                );
            }
        }

        if !sub_matches.is_empty() {
            ctx.mount_text(
                self.list_slot,
                lang.text("widget.candlestick.indicator.sub"),
                TextRole::Micro,
                p.text_muted,
                LayoutStyle::default().padding(LogicalEdges::xy(px(6.0), px(4.0))),
            );
            for kind in sub_matches {
                self.mount_indicator_row(
                    ctx,
                    kind,
                    config.is_enabled(kind),
                    lang,
                    Rc::clone(&actions),
                );
            }
        }
    }

    fn mount_indicator_row(
        &self,
        ctx: &mut UiContext<'_>,
        kind: IndicatorKind,
        enabled: bool,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
    ) {
        let p = ctx.theme.palette;
        let is_selected = self.selected == kind;
        let bg = if is_selected {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        };
        let row = ctx.mount_box(
            self.list_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(30.0))
                .flex_shrink(0.0)
                .padding(LogicalEdges::xy(px(6.0), px(0.0)))
                .align_center()
                .gap(px(8.0), px(0.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(bg)
                .with_radius(ctx.theme.radius.control),
        );
        attach_row_motion(ctx, row, bg, false);
        ctx.set_cursor(row, Cursor::Pointer);

        let label = lang.text(kind.label_key());
        let check_act = Rc::clone(&actions);
        let check_state = if enabled {
            CheckState::Checked
        } else {
            CheckState::Unchecked
        };
        let cb_handle = Checkbox::new(label.clone(), check_state).mount_with(ctx, row, move || {
            check_act
                .borrow_mut()
                .push(IndicatorModalAction::SetEnabled(kind, !enabled));
        });
        ctx.window
            .on_event(cb_handle.root(), EventPhase::Target, |ev, _| {
                if matches!(ev.event, RoutedEvent::PointerDown { .. }) {
                    Propagation::Stop
                } else {
                    Propagation::Continue
                }
            });

        let select_btn = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .align_center(),
            VisualStyle::default(),
        );
        ctx.set_a11y(
            select_btn,
            accesskit::Role::ListBoxOption,
            label.clone(),
            None,
        );
        ctx.set_a11y_selected(select_btn, Some(is_selected));
        ctx.set_focusable(select_btn, FocusPolicy::TabStop);
        ctx.set_cursor(select_btn, Cursor::Pointer);

        let mut ts = ctx.theme.text_style(
            TextRole::Body,
            if is_selected {
                p.accent
            } else {
                p.text_primary
            },
        );
        ts.wrap = TextWrap::NoWrap;
        ts.overflow = TextOverflow::Ellipsis;
        ts.max_lines = Some(1);
        let txt = ctx.mount_text_styled(
            select_btn,
            label,
            ts,
            LayoutStyle::default().flex_grow(1.0).min_width(px(0.0)),
        );
        ctx.window.set_pointer_transparent(txt, true);

        let sel_act = Rc::clone(&actions);
        wire_click_handler(ctx, select_btn, false, move || {
            sel_act
                .borrow_mut()
                .push(IndicatorModalAction::SelectKind(kind));
        });
    }

    pub fn refresh_detail(
        &mut self,
        ctx: &mut UiContext<'_>,
        config: &CandlestickIndicatorConfig,
        lang: &LanguageState,
        actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
    ) {
        if !ctx.window.is_alive(self.detail_slot) {
            return;
        }
        ctx.clear_children(self.detail_slot);
        let p = ctx.theme.palette;
        let kind = self.selected;

        let hdr = ctx.mount_box(
            self.detail_slot,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .justify_between(),
            VisualStyle::default(),
        );
        ctx.mount_text(
            hdr,
            lang.text(kind.label_key()),
            TextRole::PanelTitle,
            p.text_primary,
            LayoutStyle::default(),
        );
        let reset_act = Rc::clone(&actions);
        Button::new(lang.text("widget.candlestick.indicator.reset"))
            .tone(ButtonTone::Ghost)
            .size(ControlSize::Xs)
            .leading_icon(IconName::Refresh)
            .mount_with(ctx, hdr, move || {
                reset_act
                    .borrow_mut()
                    .push(IndicatorModalAction::ResetDefaults(kind));
            });

        let mut err_ts = ctx.theme.text_style(TextRole::Micro, p.danger);
        err_ts.wrap = TextWrap::Word;
        let error_node = ctx.mount_text_styled(
            self.detail_slot,
            lang.text("widget.candlestick.indicator.period_invalid"),
            err_ts,
            LayoutStyle::default().width_percent(1.0).display_none(),
        );
        self.error_node = Some(error_node);

        match kind {
            IndicatorKind::Ma => {
                mount_line_series_editor(
                    ctx,
                    self.detail_slot,
                    error_node,
                    IndicatorKind::Ma,
                    &config.ma.lines,
                    lang,
                    actions,
                );
            }
            IndicatorKind::Ema => {
                mount_line_series_editor(
                    ctx,
                    self.detail_slot,
                    error_node,
                    IndicatorKind::Ema,
                    &config.ema.lines,
                    lang,
                    actions,
                );
            }
            IndicatorKind::Rsi => {
                mount_line_series_editor(
                    ctx,
                    self.detail_slot,
                    error_node,
                    IndicatorKind::Rsi,
                    &config.rsi.lines,
                    lang,
                    actions,
                );
            }
            IndicatorKind::Vol => {
                let mut desc_ts = ctx.theme.text_style(TextRole::Body, p.text_secondary);
                desc_ts.wrap = TextWrap::Word;
                ctx.mount_text_styled(
                    self.detail_slot,
                    lang.text("widget.candlestick.indicator.vol_description"),
                    desc_ts,
                    LayoutStyle::default().width_percent(1.0),
                );
            }
            IndicatorKind::Macd => {
                let cfg = config.macd;
                mount_period_field(
                    ctx,
                    self.detail_slot,
                    Rc::clone(&actions),
                    lang.text("widget.candlestick.indicator.short_period"),
                    cfg.short_period,
                    {
                        let act = Rc::clone(&actions);
                        move |period, rebuild_detail| {
                            act.borrow_mut().push(IndicatorModalAction::SetMacdShort {
                                period,
                                rebuild_detail,
                            });
                        }
                    },
                );
                mount_period_field(
                    ctx,
                    self.detail_slot,
                    Rc::clone(&actions),
                    lang.text("widget.candlestick.indicator.long_period"),
                    cfg.long_period,
                    {
                        let act = Rc::clone(&actions);
                        move |period, rebuild_detail| {
                            act.borrow_mut().push(IndicatorModalAction::SetMacdLong {
                                period,
                                rebuild_detail,
                            });
                        }
                    },
                );
                mount_period_field(
                    ctx,
                    self.detail_slot,
                    Rc::clone(&actions),
                    lang.text("widget.candlestick.indicator.signal_period"),
                    cfg.signal_period,
                    {
                        let act = Rc::clone(&actions);
                        move |period, rebuild_detail| {
                            act.borrow_mut().push(IndicatorModalAction::SetMacdSignal {
                                period,
                                rebuild_detail,
                            });
                        }
                    },
                );
                let toggles = ctx.mount_box(
                    self.detail_slot,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(px(16.0), px(0.0)),
                    VisualStyle::default(),
                );
                let act_dif = Rc::clone(&actions);
                Checkbox::new(
                    lang.text("widget.candlestick.indicator.dif"),
                    bool_check_state(cfg.dif),
                )
                .mount_with(ctx, toggles, move || {
                    act_dif
                        .borrow_mut()
                        .push(IndicatorModalAction::SetMacdDif(!cfg.dif));
                });
                let act_dea = Rc::clone(&actions);
                Checkbox::new(
                    lang.text("widget.candlestick.indicator.dea"),
                    bool_check_state(cfg.dea),
                )
                .mount_with(ctx, toggles, move || {
                    act_dea
                        .borrow_mut()
                        .push(IndicatorModalAction::SetMacdDea(!cfg.dea));
                });
            }
            IndicatorKind::Kdj => {
                let cfg = config.kdj;
                mount_period_field(
                    ctx,
                    self.detail_slot,
                    Rc::clone(&actions),
                    lang.text("widget.candlestick.indicator.period"),
                    cfg.period,
                    {
                        let act = Rc::clone(&actions);
                        move |period, rebuild_detail| {
                            act.borrow_mut().push(IndicatorModalAction::SetKdjPeriod {
                                period,
                                rebuild_detail,
                            });
                        }
                    },
                );
                mount_period_field(
                    ctx,
                    self.detail_slot,
                    Rc::clone(&actions),
                    lang.text("widget.candlestick.indicator.smoothing_1"),
                    cfg.smoothing_1,
                    {
                        let act = Rc::clone(&actions);
                        move |period, rebuild_detail| {
                            act.borrow_mut()
                                .push(IndicatorModalAction::SetKdjSmoothing1 {
                                    period,
                                    rebuild_detail,
                                });
                        }
                    },
                );
                mount_period_field(
                    ctx,
                    self.detail_slot,
                    Rc::clone(&actions),
                    lang.text("widget.candlestick.indicator.smoothing_2"),
                    cfg.smoothing_2,
                    {
                        let act = Rc::clone(&actions);
                        move |period, rebuild_detail| {
                            act.borrow_mut()
                                .push(IndicatorModalAction::SetKdjSmoothing2 {
                                    period,
                                    rebuild_detail,
                                });
                        }
                    },
                );
                let toggles = ctx.mount_box(
                    self.detail_slot,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(px(16.0), px(0.0)),
                    VisualStyle::default(),
                );
                let act_k = Rc::clone(&actions);
                Checkbox::new(
                    lang.text("widget.candlestick.indicator.k"),
                    bool_check_state(cfg.k),
                )
                .mount_with(ctx, toggles, move || {
                    act_k
                        .borrow_mut()
                        .push(IndicatorModalAction::SetKdjK(!cfg.k));
                });
                let act_d = Rc::clone(&actions);
                Checkbox::new(
                    lang.text("widget.candlestick.indicator.d"),
                    bool_check_state(cfg.d),
                )
                .mount_with(ctx, toggles, move || {
                    act_d
                        .borrow_mut()
                        .push(IndicatorModalAction::SetKdjD(!cfg.d));
                });
                let act_j = Rc::clone(&actions);
                Checkbox::new(
                    lang.text("widget.candlestick.indicator.j"),
                    bool_check_state(cfg.j),
                )
                .mount_with(ctx, toggles, move || {
                    act_j
                        .borrow_mut()
                        .push(IndicatorModalAction::SetKdjJ(!cfg.j));
                });
            }
        }
    }
}

pub fn apply_modal_action(
    config: &mut CandlestickIndicatorConfig,
    action: &IndicatorModalAction,
) -> (bool, bool, bool) {
    match action {
        IndicatorModalAction::SetEnabled(kind, enabled) => {
            if config.is_enabled(*kind) == *enabled {
                return (false, false, false);
            }
            config.set_enabled(*kind, *enabled);
            (true, true, false)
        }
        IndicatorModalAction::SetLinePeriod {
            kind,
            index,
            period,
            rebuild_detail,
        } => {
            let lines = match kind {
                IndicatorKind::Ma => &mut config.ma.lines,
                IndicatorKind::Ema => &mut config.ema.lines,
                IndicatorKind::Rsi => &mut config.rsi.lines,
                _ => return (false, false, false),
            };
            if let Some(line) = lines.get_mut(*index) {
                let p = clamp_period(*period);
                if line.period != p {
                    line.period = p;
                    return (true, false, *rebuild_detail);
                }
            }
            (false, false, false)
        }
        IndicatorModalAction::SetLineColor {
            kind,
            index,
            color_index,
        } => {
            let lines = match kind {
                IndicatorKind::Ma => &mut config.ma.lines,
                IndicatorKind::Ema => &mut config.ema.lines,
                IndicatorKind::Rsi => &mut config.rsi.lines,
                _ => return (false, false, false),
            };
            if let Some(line) = lines.get_mut(*index) {
                let ci = color_index % INDICATOR_PALETTE_LEN as u8;
                if line.color_index != ci {
                    line.color_index = ci;
                    return (true, false, true);
                }
            }
            (false, false, false)
        }
        IndicatorModalAction::AddLine(kind) => {
            let lines = match kind {
                IndicatorKind::Ma => &mut config.ma.lines,
                IndicatorKind::Ema => &mut config.ema.lines,
                IndicatorKind::Rsi => &mut config.rsi.lines,
                _ => return (false, false, false),
            };
            if lines.len() >= MAX_INDICATOR_LINES {
                return (false, false, false);
            }
            let next_p = lines
                .last()
                .map_or(10, |l| clamp_period(l.period.saturating_add(10)));
            let next_c = (lines.len() % INDICATOR_PALETTE_LEN) as u8;
            lines.push(IndicatorLineConfig::new(next_p, next_c));
            (true, false, true)
        }
        IndicatorModalAction::RemoveLine { kind, index } => {
            let lines = match kind {
                IndicatorKind::Ma => &mut config.ma.lines,
                IndicatorKind::Ema => &mut config.ema.lines,
                IndicatorKind::Rsi => &mut config.rsi.lines,
                _ => return (false, false, false),
            };
            if lines.len() > 1 && *index < lines.len() {
                lines.remove(*index);
                return (true, false, true);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetMacdShort {
            period,
            rebuild_detail,
        } => {
            let p = clamp_period(*period);
            if config.macd.short_period != p {
                config.macd.short_period = p;
                return (true, false, *rebuild_detail);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetMacdLong {
            period,
            rebuild_detail,
        } => {
            let p = clamp_period(*period);
            if config.macd.long_period != p {
                config.macd.long_period = p;
                return (true, false, *rebuild_detail);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetMacdSignal {
            period,
            rebuild_detail,
        } => {
            let p = clamp_period(*period);
            if config.macd.signal_period != p {
                config.macd.signal_period = p;
                return (true, false, *rebuild_detail);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetMacdDif(v) => {
            if config.macd.dif != *v {
                config.macd.dif = *v;
                return (true, false, true);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetMacdDea(v) => {
            if config.macd.dea != *v {
                config.macd.dea = *v;
                return (true, false, true);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetKdjPeriod {
            period,
            rebuild_detail,
        } => {
            let p = clamp_period(*period);
            if config.kdj.period != p {
                config.kdj.period = p;
                return (true, false, *rebuild_detail);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetKdjSmoothing1 {
            period,
            rebuild_detail,
        } => {
            let p = clamp_period(*period);
            if config.kdj.smoothing_1 != p {
                config.kdj.smoothing_1 = p;
                return (true, false, *rebuild_detail);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetKdjSmoothing2 {
            period,
            rebuild_detail,
        } => {
            let p = clamp_period(*period);
            if config.kdj.smoothing_2 != p {
                config.kdj.smoothing_2 = p;
                return (true, false, *rebuild_detail);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetKdjK(v) => {
            if config.kdj.k != *v {
                config.kdj.k = *v;
                return (true, false, true);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetKdjD(v) => {
            if config.kdj.d != *v {
                config.kdj.d = *v;
                return (true, false, true);
            }
            (false, false, false)
        }
        IndicatorModalAction::SetKdjJ(v) => {
            if config.kdj.j != *v {
                config.kdj.j = *v;
                return (true, false, true);
            }
            (false, false, false)
        }
        IndicatorModalAction::ResetDefaults(kind) => {
            config.reset_defaults(*kind);
            (true, true, true)
        }
        IndicatorModalAction::SearchChanged(_)
        | IndicatorModalAction::SelectKind(_)
        | IndicatorModalAction::PeriodInvalid(_)
        | IndicatorModalAction::Dismiss => (false, false, false),
    }
}

impl IndicatorModal {
    pub fn set_period_invalid(&self, window: &mut Window, invalid: bool) {
        if let Some(node) = self.error_node
            && window.is_alive(node)
        {
            let lay = if invalid {
                LayoutStyle::default().width_percent(1.0)
            } else {
                LayoutStyle::default().width_percent(1.0).display_none()
            };
            let _ = window.set_layout_style(node, lay);
        }
    }
}

fn matches_indicator(kind: IndicatorKind, query_lower: &str, lang: &LanguageState) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if kind.code().to_ascii_lowercase().contains(query_lower) {
        return true;
    }
    lang.text(kind.label_key())
        .to_ascii_lowercase()
        .contains(query_lower)
}

fn bool_check_state(v: bool) -> CheckState {
    if v {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    }
}

fn mount_line_series_editor(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    error_node: NodeId,
    kind: IndicatorKind,
    lines: &[IndicatorLineConfig],
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<IndicatorModalAction>>>,
) {
    let p = ctx.theme.palette;
    let can_remove = lines.len() > 1;
    for (index, line) in lines.iter().enumerate() {
        let row = ctx.mount_box(
            parent,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_shrink(0.0)
                .align_center()
                .justify_between()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );

        let left_group = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );

        let period = line.period;
        let dec_act = Rc::clone(&actions);
        IconButton::new(IconName::Minus, format_smolstr!("{} -", kind.code()))
            .size(ControlSize::Xs)
            .disabled(period <= PERIOD_MIN)
            .mount_with(ctx, left_group, move || {
                dec_act
                    .borrow_mut()
                    .push(IndicatorModalAction::SetLinePeriod {
                        kind,
                        index,
                        period: clamp_period(period.saturating_sub(1)),
                        rebuild_detail: true,
                    });
            });

        let change_act = Rc::clone(&actions);
        let input_val = format_smolstr!("{period}");
        let label = format_smolstr!("{} {}", kind.code(), index + 1);
        let (_, text_node) = TextInput::new(input_val)
            .size(ControlSize::Xs)
            .width(px(58.0))
            .a11y_label(label)
            .mount_with(
                ctx,
                left_group,
                move |raw| {
                    if let Some(parsed) = parse_valid_period(&raw) {
                        let mut q = change_act.borrow_mut();
                        q.push(IndicatorModalAction::PeriodInvalid(false));
                        q.push(IndicatorModalAction::SetLinePeriod {
                            kind,
                            index,
                            period: parsed,
                            rebuild_detail: false,
                        });
                    } else {
                        change_act
                            .borrow_mut()
                            .push(IndicatorModalAction::PeriodInvalid(true));
                    }
                },
                |_| {},
            );
        let _ = (text_node, error_node);

        let inc_act = Rc::clone(&actions);
        IconButton::new(IconName::Plus, format_smolstr!("{} +", kind.code()))
            .size(ControlSize::Xs)
            .disabled(period >= PERIOD_MAX)
            .mount_with(ctx, left_group, move || {
                inc_act
                    .borrow_mut()
                    .push(IndicatorModalAction::SetLinePeriod {
                        kind,
                        index,
                        period: clamp_period(period.saturating_add(1)),
                        rebuild_detail: true,
                    });
            });

        let swatches = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        for ci in 0..(INDICATOR_PALETTE_LEN as u8) {
            let col = indicator_color(&ctx.theme, ci);
            let active = line.color_index == ci;
            let border = if active { p.accent } else { p.content_border };
            let sw = ctx.mount_box(
                swatches,
                LayoutStyle::default().size(px(16.0), px(16.0)),
                VisualStyle::default()
                    .with_background(col)
                    .with_radius(ctx.theme.radius.control)
                    .with_border(px(if active { 2.0 } else { 1.0 }), border),
            );
            ctx.set_a11y(
                sw,
                accesskit::Role::Button,
                format_smolstr!(
                    "{} {}",
                    lang.text("widget.candlestick.indicator.line_color"),
                    ci + 1
                ),
                None,
            );
            ctx.set_focusable(sw, FocusPolicy::TabStop);
            ctx.set_cursor(sw, Cursor::Pointer);
            let sw_act = Rc::clone(&actions);
            wire_click_handler(ctx, sw, false, move || {
                sw_act
                    .borrow_mut()
                    .push(IndicatorModalAction::SetLineColor {
                        kind,
                        index,
                        color_index: ci,
                    });
            });
        }

        if can_remove {
            let rm_act = Rc::clone(&actions);
            IconButton::new(
                IconName::Trash,
                lang.text("widget.candlestick.indicator.remove_line"),
            )
            .size(ControlSize::Xs)
            .mount_with(ctx, row, move || {
                rm_act
                    .borrow_mut()
                    .push(IndicatorModalAction::RemoveLine { kind, index });
            });
        }
    }

    let add_act = Rc::clone(&actions);
    Button::new(lang.text("widget.candlestick.indicator.add_line"))
        .tone(ButtonTone::Secondary)
        .size(ControlSize::Xs)
        .leading_icon(IconName::Plus)
        .disabled(lines.len() >= MAX_INDICATOR_LINES)
        .mount_with(ctx, parent, move || {
            add_act
                .borrow_mut()
                .push(IndicatorModalAction::AddLine(kind));
        });
}

fn mount_period_field(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    actions_for_invalid: Rc<RefCell<Vec<IndicatorModalAction>>>,
    label: SmolStr,
    value: u16,
    on_value: impl FnMut(u16, bool) + 'static,
) {
    let p = ctx.theme.palette;
    let cb: Rc<RefCell<dyn FnMut(u16, bool)>> = Rc::new(RefCell::new(on_value));
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .align_center()
            .justify_between()
            .gap(px(8.0), px(0.0)),
        VisualStyle::default(),
    );
    ctx.mount_text(
        row,
        label.clone(),
        TextRole::Body,
        p.text_secondary,
        LayoutStyle::default(),
    );

    let controls = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );

    let dec_cb = Rc::clone(&cb);
    IconButton::new(IconName::Minus, format_smolstr!("{label} -"))
        .size(ControlSize::Xs)
        .disabled(value <= PERIOD_MIN)
        .mount_with(ctx, controls, move || {
            (dec_cb.borrow_mut())(clamp_period(value.saturating_sub(1)), true);
        });

    let ch_cb = Rc::clone(&cb);
    let ch_inv = Rc::clone(&actions_for_invalid);
    let _ = TextInput::new(format_smolstr!("{value}"))
        .size(ControlSize::Xs)
        .width(px(64.0))
        .a11y_label(label.clone())
        .mount_with(
            ctx,
            controls,
            move |raw| {
                if let Some(parsed) = parse_valid_period(&raw) {
                    ch_inv
                        .borrow_mut()
                        .push(IndicatorModalAction::PeriodInvalid(false));
                    (ch_cb.borrow_mut())(parsed, false);
                } else {
                    ch_inv
                        .borrow_mut()
                        .push(IndicatorModalAction::PeriodInvalid(true));
                }
            },
            |_| {},
        );

    let inc_cb = Rc::clone(&cb);
    IconButton::new(IconName::Plus, format_smolstr!("{label} +"))
        .size(ControlSize::Xs)
        .disabled(value >= PERIOD_MAX)
        .mount_with(ctx, controls, move || {
            (inc_cb.borrow_mut())(clamp_period(value.saturating_add(1)), true);
        });
}

pub fn parse_valid_period(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: u16 = trimmed.parse().ok()?;
    (PERIOD_MIN..=PERIOD_MAX).contains(&val).then_some(val)
}

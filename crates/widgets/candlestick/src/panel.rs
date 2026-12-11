use std::{cell::RefCell, rc::Rc};

use smol_str::{SmolStr, format_smolstr};
use ui_core::{
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::TextWrap,
    tree::{NodeId, ScrollAxes},
};
use ui_kit::{
    controls::{
        button::{ButtonTone, IconButton},
        toggle::{CheckState, Checkbox},
    },
    kit::{context::UiContext, icon::IconName},
    theme::{ControlSize, SurfaceRole, TextRole},
};
use widget::services::LanguageState;

use crate::config::{
    CandlestickIndicatorConfig, IndicatorKind, LineSeriesIndicatorConfig, MAX_INDICATOR_LINES,
    PERIOD_MAX, PERIOD_MIN,
};

pub const INDICATOR_PANEL_WIDTH: f32 = 240.0;

#[derive(Clone, Copy, Debug)]
pub enum IndicatorPanelAction {
    Close,
    ToggleIndicator(IndicatorKind),
    AddLine(IndicatorKind),
    RemoveLine {
        kind: IndicatorKind,
        index: usize,
    },
    StepLinePeriod {
        kind: IndicatorKind,
        index: usize,
        delta: i16,
    },
    StepMacdPeriod {
        field: MacdField,
        delta: i16,
    },
    ToggleMacdLine(MacdLine),
    StepKdjPeriod {
        field: KdjField,
        delta: i16,
    },
    ToggleKdjLine(KdjLine),
}

#[derive(Clone, Copy, Debug)]
pub enum MacdField {
    Short,
    Long,
    Signal,
}

#[derive(Clone, Copy, Debug)]
pub enum MacdLine {
    Dif,
    Dea,
}

#[derive(Clone, Copy, Debug)]
pub enum KdjField {
    Period,
    Smoothing1,
    Smoothing2,
}

#[derive(Clone, Copy, Debug)]
pub enum KdjLine {
    K,
    D,
    J,
}

pub fn apply_panel_action(
    config: &mut CandlestickIndicatorConfig,
    action: IndicatorPanelAction,
) -> bool {
    match action {
        IndicatorPanelAction::Close => false,
        IndicatorPanelAction::ToggleIndicator(kind) => {
            config.toggle(kind);
            true
        }
        IndicatorPanelAction::AddLine(kind) => {
            let series = match kind {
                IndicatorKind::Ma => &mut config.ma,
                IndicatorKind::Ema => &mut config.ema,
                IndicatorKind::Rsi => &mut config.rsi,
                _ => return false,
            };
            if series.lines.len() >= MAX_INDICATOR_LINES {
                return false;
            }
            let next_period = series
                .lines
                .last()
                .map_or(10, |l| l.period.saturating_add(10).min(PERIOD_MAX));
            let next_color = (series.lines.len() as u8) % 6;
            series.lines.push(crate::config::IndicatorLineConfig::new(
                next_period,
                next_color,
            ));
            true
        }
        IndicatorPanelAction::RemoveLine { kind, index } => {
            let series = match kind {
                IndicatorKind::Ma => &mut config.ma,
                IndicatorKind::Ema => &mut config.ema,
                IndicatorKind::Rsi => &mut config.rsi,
                _ => return false,
            };
            if series.lines.len() <= 1 || index >= series.lines.len() {
                return false;
            }
            series.lines.remove(index);
            true
        }
        IndicatorPanelAction::StepLinePeriod { kind, index, delta } => {
            let series = match kind {
                IndicatorKind::Ma => &mut config.ma,
                IndicatorKind::Ema => &mut config.ema,
                IndicatorKind::Rsi => &mut config.rsi,
                _ => return false,
            };
            let Some(line) = series.lines.get_mut(index) else {
                return false;
            };
            let next = step_period(line.period, delta);
            if next == line.period {
                return false;
            }
            line.period = next;
            true
        }
        IndicatorPanelAction::StepMacdPeriod { field, delta } => {
            let target = match field {
                MacdField::Short => &mut config.macd.short_period,
                MacdField::Long => &mut config.macd.long_period,
                MacdField::Signal => &mut config.macd.signal_period,
            };
            let next = step_period(*target, delta);
            if next == *target {
                return false;
            }
            *target = next;
            true
        }
        IndicatorPanelAction::ToggleMacdLine(line) => {
            match line {
                MacdLine::Dif => config.macd.dif = !config.macd.dif,
                MacdLine::Dea => config.macd.dea = !config.macd.dea,
            }
            true
        }
        IndicatorPanelAction::StepKdjPeriod { field, delta } => {
            let target = match field {
                KdjField::Period => &mut config.kdj.period,
                KdjField::Smoothing1 => &mut config.kdj.smoothing_1,
                KdjField::Smoothing2 => &mut config.kdj.smoothing_2,
            };
            let next = step_period(*target, delta);
            if next == *target {
                return false;
            }
            *target = next;
            true
        }
        IndicatorPanelAction::ToggleKdjLine(line) => {
            match line {
                KdjLine::K => config.kdj.k = !config.kdj.k,
                KdjLine::D => config.kdj.d = !config.kdj.d,
                KdjLine::J => config.kdj.j = !config.kdj.j,
            }
            true
        }
    }
}

pub fn mount_indicator_panel(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    config: &CandlestickIndicatorConfig,
    sink: Rc<RefCell<Vec<IndicatorPanelAction>>>,
) {
    let divider = ctx.theme.palette.divider;
    let panel_bg = ctx.theme.palette.glass_panel;
    let container = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .column()
            .fill()
            .min_size(px(0.0), px(0.0))
            .overflow_hidden(),
        VisualStyle::default().with_background(panel_bg),
    );
    ctx.set_a11y(
        container,
        accesskit::Role::Region,
        lang.text("widget.candlestick.indicator.settings"),
        None,
    );

    let header = ctx.mount_box(
        container,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .height(px(30.0))
            .flex_shrink(0.0)
            .padding(LogicalEdges::xy(px(10.0), px(0.0)))
            .align_center()
            .justify_between(),
        VisualStyle::default(),
    );
    let mut title_style = ctx
        .theme
        .text_style(TextRole::Label, ctx.theme.palette.text_primary);
    title_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        header,
        lang.text("widget.candlestick.indicator.settings"),
        title_style,
        LayoutStyle::default(),
    );

    let sink_close = Rc::clone(&sink);
    IconButton::new(IconName::Close, lang.text("common.close"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .mount_with(ctx, header, move || {
            sink_close.borrow_mut().push(IndicatorPanelAction::Close);
        });

    ctx.mount_box(
        container,
        LayoutStyle::default()
            .width_percent(1.0)
            .height(px(1.0))
            .flex_shrink(0.0),
        VisualStyle::default().with_background(divider),
    );

    let body = ctx.mount_box(
        container,
        LayoutStyle::default()
            .column()
            .flex_grow(1.0)
            .width_percent(1.0)
            .min_height(px(0.0))
            .padding(LogicalEdges::all(px(8.0)))
            .gap(px(0.0), px(8.0))
            .overflow_scroll(),
        VisualStyle::default(),
    );
    ctx.window.scroll.set_scroll(body, ScrollAxes::Vertical);

    mount_section_label(ctx, body, lang.text("widget.candlestick.indicator.main"));
    mount_line_series_card(ctx, body, lang, IndicatorKind::Ma, &config.ma, &sink);
    mount_line_series_card(ctx, body, lang, IndicatorKind::Ema, &config.ema, &sink);

    mount_section_label(ctx, body, lang.text("widget.candlestick.indicator.sub"));
    mount_vol_card(ctx, body, lang, config.vol.enabled, &sink);
    mount_macd_card(ctx, body, lang, config.macd, &sink);
    mount_line_series_card(ctx, body, lang, IndicatorKind::Rsi, &config.rsi, &sink);
    mount_kdj_card(ctx, body, lang, config.kdj, &sink);
}

fn mount_section_label(ctx: &mut UiContext<'_>, parent: NodeId, text: SmolStr) {
    let mut style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_muted);
    style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(parent, text, style, LayoutStyle::default().flex_shrink(0.0));
}

fn mount_card(ctx: &mut UiContext<'_>, parent: NodeId) -> NodeId {
    ctx.mount_surface(
        parent,
        SurfaceRole::Content,
        LayoutStyle::default()
            .column()
            .width_percent(1.0)
            .flex_shrink(0.0)
            .padding(LogicalEdges::all(px(7.0)))
            .gap(px(0.0), px(5.0)),
    )
}

fn mount_line_series_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    kind: IndicatorKind,
    series: &LineSeriesIndicatorConfig,
    sink: &Rc<RefCell<Vec<IndicatorPanelAction>>>,
) {
    let card = mount_card(ctx, parent);
    let label = lang.text(kind.label_key());
    let top_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between(),
        VisualStyle::default(),
    );
    let sink_toggle = Rc::clone(sink);
    Checkbox::new(label.clone(), check_state(series.enabled)).mount_with(ctx, top_row, move || {
        sink_toggle
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleIndicator(kind));
    });

    let sink_add = Rc::clone(sink);
    let add_label = format_smolstr!(
        "{} {label}",
        lang.text("widget.candlestick.indicator.add_line")
    );
    IconButton::new(IconName::Plus, add_label)
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .disabled(series.lines.len() >= MAX_INDICATOR_LINES)
        .mount_with(ctx, top_row, move || {
            sink_add
                .borrow_mut()
                .push(IndicatorPanelAction::AddLine(kind));
        });

    if !series.enabled {
        return;
    }

    let can_remove = series.lines.len() > 1;
    for (idx, line) in series.lines.iter().enumerate() {
        let row = ctx.mount_box(
            card,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between()
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        let left = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        let swatch_color = ctx.theme.series_color(usize::from(line.color_index));
        ctx.mount_box(
            left,
            LayoutStyle::default()
                .size(px(8.0), px(8.0))
                .flex_shrink(0.0),
            VisualStyle::default()
                .with_background(swatch_color)
                .with_radius(px(4.0)),
        );
        let mut num_style = ctx
            .theme
            .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
        num_style.wrap = TextWrap::NoWrap;
        ctx.mount_text_styled(
            left,
            format_smolstr!("{label}{}", line.period),
            num_style,
            LayoutStyle::default(),
        );

        let controls = ctx.mount_box(
            row,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(2.0), px(0.0)),
            VisualStyle::default(),
        );
        let sink_dec = Rc::clone(sink);
        IconButton::new(IconName::Minus, format_smolstr!("{label} {} -", idx + 1))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .disabled(line.period <= PERIOD_MIN)
            .mount_with(ctx, controls, move || {
                sink_dec
                    .borrow_mut()
                    .push(IndicatorPanelAction::StepLinePeriod {
                        kind,
                        index: idx,
                        delta: -1,
                    });
            });

        let sink_inc = Rc::clone(sink);
        IconButton::new(IconName::Plus, format_smolstr!("{label} {} +", idx + 1))
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .disabled(line.period >= PERIOD_MAX)
            .mount_with(ctx, controls, move || {
                sink_inc
                    .borrow_mut()
                    .push(IndicatorPanelAction::StepLinePeriod {
                        kind,
                        index: idx,
                        delta: 1,
                    });
            });

        let sink_rm = Rc::clone(sink);
        IconButton::new(
            IconName::Trash,
            format_smolstr!(
                "{} {label} {}",
                lang.text("widget.candlestick.indicator.remove_line"),
                idx + 1
            ),
        )
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .disabled(!can_remove)
        .mount_with(ctx, controls, move || {
            sink_rm
                .borrow_mut()
                .push(IndicatorPanelAction::RemoveLine { kind, index: idx });
        });
    }
}

fn mount_vol_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    enabled: bool,
    sink: &Rc<RefCell<Vec<IndicatorPanelAction>>>,
) {
    let card = mount_card(ctx, parent);
    let sink_toggle = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.vol"),
        check_state(enabled),
    )
    .mount_with(ctx, card, move || {
        sink_toggle
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleIndicator(IndicatorKind::Vol));
    });
}

fn mount_macd_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    macd: crate::config::MacdIndicatorConfig,
    sink: &Rc<RefCell<Vec<IndicatorPanelAction>>>,
) {
    let card = mount_card(ctx, parent);
    let sink_toggle = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.macd"),
        check_state(macd.enabled),
    )
    .mount_with(ctx, card, move || {
        sink_toggle
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleIndicator(IndicatorKind::Macd));
    });
    if !macd.enabled {
        return;
    }

    mount_param_stepper_row(
        ctx,
        card,
        lang.text("widget.candlestick.indicator.short_period"),
        macd.short_period,
        sink,
        IndicatorPanelAction::StepMacdPeriod {
            field: MacdField::Short,
            delta: -1,
        },
        IndicatorPanelAction::StepMacdPeriod {
            field: MacdField::Short,
            delta: 1,
        },
    );
    mount_param_stepper_row(
        ctx,
        card,
        lang.text("widget.candlestick.indicator.long_period"),
        macd.long_period,
        sink,
        IndicatorPanelAction::StepMacdPeriod {
            field: MacdField::Long,
            delta: -1,
        },
        IndicatorPanelAction::StepMacdPeriod {
            field: MacdField::Long,
            delta: 1,
        },
    );
    mount_param_stepper_row(
        ctx,
        card,
        lang.text("widget.candlestick.indicator.signal_period"),
        macd.signal_period,
        sink,
        IndicatorPanelAction::StepMacdPeriod {
            field: MacdField::Signal,
            delta: -1,
        },
        IndicatorPanelAction::StepMacdPeriod {
            field: MacdField::Signal,
            delta: 1,
        },
    );

    let line_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(px(12.0), px(0.0)),
        VisualStyle::default(),
    );
    let sink_dif = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.dif"),
        check_state(macd.dif),
    )
    .mount_with(ctx, line_row, move || {
        sink_dif
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleMacdLine(MacdLine::Dif));
    });
    let sink_dea = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.dea"),
        check_state(macd.dea),
    )
    .mount_with(ctx, line_row, move || {
        sink_dea
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleMacdLine(MacdLine::Dea));
    });
}

fn mount_kdj_card(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    lang: &LanguageState,
    kdj: crate::config::KdjIndicatorConfig,
    sink: &Rc<RefCell<Vec<IndicatorPanelAction>>>,
) {
    let card = mount_card(ctx, parent);
    let sink_toggle = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.kdj"),
        check_state(kdj.enabled),
    )
    .mount_with(ctx, card, move || {
        sink_toggle
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleIndicator(IndicatorKind::Kdj));
    });
    if !kdj.enabled {
        return;
    }

    mount_param_stepper_row(
        ctx,
        card,
        lang.text("widget.candlestick.indicator.period"),
        kdj.period,
        sink,
        IndicatorPanelAction::StepKdjPeriod {
            field: KdjField::Period,
            delta: -1,
        },
        IndicatorPanelAction::StepKdjPeriod {
            field: KdjField::Period,
            delta: 1,
        },
    );
    mount_param_stepper_row(
        ctx,
        card,
        lang.text("widget.candlestick.indicator.smoothing_1"),
        kdj.smoothing_1,
        sink,
        IndicatorPanelAction::StepKdjPeriod {
            field: KdjField::Smoothing1,
            delta: -1,
        },
        IndicatorPanelAction::StepKdjPeriod {
            field: KdjField::Smoothing1,
            delta: 1,
        },
    );
    mount_param_stepper_row(
        ctx,
        card,
        lang.text("widget.candlestick.indicator.smoothing_2"),
        kdj.smoothing_2,
        sink,
        IndicatorPanelAction::StepKdjPeriod {
            field: KdjField::Smoothing2,
            delta: -1,
        },
        IndicatorPanelAction::StepKdjPeriod {
            field: KdjField::Smoothing2,
            delta: 1,
        },
    );

    let line_row = ctx.mount_box(
        card,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .gap(px(10.0), px(0.0)),
        VisualStyle::default(),
    );
    let sink_k = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.k"),
        check_state(kdj.k),
    )
    .mount_with(ctx, line_row, move || {
        sink_k
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleKdjLine(KdjLine::K));
    });
    let sink_d = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.d"),
        check_state(kdj.d),
    )
    .mount_with(ctx, line_row, move || {
        sink_d
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleKdjLine(KdjLine::D));
    });
    let sink_j = Rc::clone(sink);
    Checkbox::new(
        lang.text("widget.candlestick.indicator.j"),
        check_state(kdj.j),
    )
    .mount_with(ctx, line_row, move || {
        sink_j
            .borrow_mut()
            .push(IndicatorPanelAction::ToggleKdjLine(KdjLine::J));
    });
}

fn mount_param_stepper_row(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    label: SmolStr,
    value: u16,
    sink: &Rc<RefCell<Vec<IndicatorPanelAction>>>,
    dec_action: IndicatorPanelAction,
    inc_action: IndicatorPanelAction,
) {
    let row = ctx.mount_box(
        parent,
        LayoutStyle::default()
            .row()
            .width_percent(1.0)
            .align_center()
            .justify_between()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );
    let mut lbl_style = ctx
        .theme
        .text_style(TextRole::Micro, ctx.theme.palette.text_secondary);
    lbl_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(row, label.clone(), lbl_style, LayoutStyle::default());

    let right = ctx.mount_box(
        row,
        LayoutStyle::default()
            .row()
            .align_center()
            .gap(px(4.0), px(0.0)),
        VisualStyle::default(),
    );
    let sink_dec = Rc::clone(sink);
    IconButton::new(IconName::Minus, format_smolstr!("{label} -"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .disabled(value <= PERIOD_MIN)
        .mount_with(ctx, right, move || {
            sink_dec.borrow_mut().push(dec_action);
        });

    let mut val_style = ctx
        .theme
        .text_style(TextRole::Numeric, ctx.theme.palette.text_primary);
    val_style.wrap = TextWrap::NoWrap;
    ctx.mount_text_styled(
        right,
        format_smolstr!("{value}"),
        val_style,
        LayoutStyle::default(),
    );

    let sink_inc = Rc::clone(sink);
    IconButton::new(IconName::Plus, format_smolstr!("{label} +"))
        .size(ControlSize::Xs)
        .tone(ButtonTone::Ghost)
        .disabled(value >= PERIOD_MAX)
        .mount_with(ctx, right, move || {
            sink_inc.borrow_mut().push(inc_action);
        });
}

const fn check_state(enabled: bool) -> CheckState {
    if enabled {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    }
}

fn step_period(current: u16, delta: i16) -> u16 {
    let next = i32::from(current) + i32::from(delta);
    next.clamp(i32::from(PERIOD_MIN), i32::from(PERIOD_MAX)) as u16
}

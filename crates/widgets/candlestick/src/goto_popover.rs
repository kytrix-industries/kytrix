use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use time::UtcOffset;
use ui::{
    app::Window,
    controls::{
        button::{Button, ButtonTone, IconButton},
        input::TextInput,
        overlay::{Popover, PopoverHandle},
    },
    interaction::{PopupAlign, PopupSide},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalEdges, px},
    style::{LayoutStyle, VisualStyle},
    text::shaper::TextWrap,
    theme::{ControlSize, TextRole, Theme},
    tree::NodeId,
};
use widget::services::LanguageState;

use crate::time_axis::{format_date_time_inputs, parse_go_to_datetime};

const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug)]
pub enum GoToAction {
    JumpTo(i64),
    Dismiss,
}

#[derive(Debug)]
pub struct GoToPopoverHandle {
    pub popover: PopoverHandle,
    pub date_input: NodeId,
    pub time_input: NodeId,
    pub error_node: NodeId,
    pub offset: UtcOffset,
}

impl GoToPopoverHandle {
    pub fn root(&self) -> NodeId {
        self.popover.panel()
    }

    pub fn dismiss(self, window: &mut Window, _theme: &Theme, discard_popup: bool) {
        if discard_popup {
            self.popover.dismiss(window);
        }
    }

    pub fn set_datetime_preset(&self, window: &mut Window, ts_ms: i64) {
        let (date_s, time_s) = format_date_time_inputs(ts_ms, self.offset);
        window.set_editor_text(self.date_input, &date_s);
        window.set_editor_text(self.time_input, &time_s);
        let _ = window.set_layout_style(self.error_node, LayoutStyle::default().display_none());
    }

    pub fn show_invalid(&self, window: &mut Window) {
        let _ = window.set_layout_style(self.error_node, LayoutStyle::default().width_percent(1.0));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn open_goto_popover(
    ctx: &mut UiContext<'_>,
    trigger: NodeId,
    initial_ts_ms: i64,
    offset: UtcOffset,
    lang: &LanguageState,
    actions: Rc<RefCell<Vec<GoToAction>>>,
) -> Option<GoToPopoverHandle> {
    if !ctx.window.is_alive(trigger) {
        return None;
    }
    let (init_date, init_time) = format_date_time_inputs(initial_ts_ms, offset);
    let captured = Rc::new(Cell::new(None));
    let captured_out = Rc::clone(&captured);
    let dis_act = Rc::clone(&actions);

    let popover = Popover::new()
        .side(PopupSide::Top)
        .align(PopupAlign::Start)
        .offset(4.0)
        .margin(6.0)
        .width(px(276.0))
        .padding(LogicalEdges::all(px(12.0)))
        .trap_focus(true)
        .a11y_label(lang.text("widget.candlestick.go_to_title"))
        .open_anchored(
            ctx,
            trigger,
            move |c, overlay| {
                let p = c.theme.palette;
                let col = c.mount_box(
                    overlay,
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), px(8.0)),
                    VisualStyle::default(),
                );

                let header = c.mount_box(
                    col,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .justify_between(),
                    VisualStyle::default(),
                );
                c.mount_text(
                    header,
                    lang.text("widget.candlestick.go_to_title"),
                    TextRole::PanelTitle,
                    p.text_primary,
                    LayoutStyle::default(),
                );
                let close_actions = Rc::clone(&actions);
                IconButton::new(IconName::Close, lang.text("common.close"))
                    .size(ControlSize::Xs)
                    .mount_with(c, header, move || {
                        close_actions.borrow_mut().push(GoToAction::Dismiss);
                    });

                let preset_row = c.mount_box(
                    col,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(px(6.0), px(0.0)),
                    VisualStyle::default(),
                );

                let date_val = Rc::new(RefCell::new(init_date.clone()));
                let time_val = Rc::new(RefCell::new(init_time.clone()));

                let fields_row = c.mount_box(
                    col,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(px(8.0), px(0.0)),
                    VisualStyle::default(),
                );

                let date_col = c.mount_box(
                    fields_row,
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .min_width(px(0.0))
                        .gap(px(0.0), px(4.0)),
                    VisualStyle::default(),
                );
                c.mount_text(
                    date_col,
                    lang.text("widget.candlestick.go_to_date"),
                    TextRole::Meta,
                    p.text_muted,
                    LayoutStyle::default(),
                );

                let time_col = c.mount_box(
                    fields_row,
                    LayoutStyle::default()
                        .column()
                        .width(px(86.0))
                        .flex_shrink(0.0)
                        .gap(px(0.0), px(4.0)),
                    VisualStyle::default(),
                );
                c.mount_text(
                    time_col,
                    lang.text("widget.candlestick.go_to_time"),
                    TextRole::Meta,
                    p.text_muted,
                    LayoutStyle::default(),
                );

                let mut err_ts = c.theme.text_style(TextRole::Meta, p.danger);
                err_ts.wrap = TextWrap::Word;
                let error_node = c.mount_text_styled(
                    col,
                    lang.text("widget.candlestick.go_to_invalid"),
                    err_ts,
                    LayoutStyle::default().width_percent(1.0).display_none(),
                );

                let submit_fn: Rc<RefCell<dyn FnMut()>> = {
                    let d_val = Rc::clone(&date_val);
                    let t_val = Rc::clone(&time_val);
                    let act = Rc::clone(&actions);
                    Rc::new(RefCell::new(move || {
                        let d = d_val.borrow().clone();
                        let t = t_val.borrow().clone();
                        if let Some(ts) = parse_go_to_datetime(&d, &t, offset) {
                            act.borrow_mut().push(GoToAction::JumpTo(ts));
                        } else {
                            act.borrow_mut().push(GoToAction::JumpTo(i64::MIN));
                        }
                    }))
                };

                let d_change = Rc::clone(&date_val);
                let d_submit = Rc::clone(&submit_fn);
                let date_input = TextInput::new(init_date)
                    .size(ControlSize::Sm)
                    .placeholder("YYYY-MM-DD")
                    .a11y_label(lang.text("widget.candlestick.go_to_date"))
                    .mount_with(
                        c,
                        date_col,
                        move |next| {
                            *d_change.borrow_mut() = next;
                        },
                        move |_| {
                            (d_submit.borrow_mut())();
                        },
                    )
                    .text_node();

                let t_change = Rc::clone(&time_val);
                let t_submit = Rc::clone(&submit_fn);
                let time_input = TextInput::new(init_time)
                    .size(ControlSize::Sm)
                    .placeholder("HH:MM")
                    .a11y_label(lang.text("widget.candlestick.go_to_time"))
                    .mount_with(
                        c,
                        time_col,
                        move |next| {
                            *t_change.borrow_mut() = next;
                        },
                        move |_| {
                            (t_submit.borrow_mut())();
                        },
                    )
                    .text_node();

                let presets = [
                    ("widget.candlestick.go_to_preset_1d", DAY_MS),
                    ("widget.candlestick.go_to_preset_1w", DAY_MS * 7),
                    ("widget.candlestick.go_to_preset_1m", DAY_MS * 30),
                ];
                for (key, delta) in presets {
                    let target_ts = initial_ts_ms.saturating_sub(delta);
                    let d_val = Rc::clone(&date_val);
                    let t_val = Rc::clone(&time_val);
                    let act = Rc::clone(&actions);
                    Button::new(lang.text(key))
                        .tone(ButtonTone::Secondary)
                        .size(ControlSize::Xs)
                        .mount_with(c, preset_row, move || {
                            let (ds, ts) = format_date_time_inputs(target_ts, offset);
                            *d_val.borrow_mut() = ds;
                            *t_val.borrow_mut() = ts;
                            act.borrow_mut().push(GoToAction::JumpTo(target_ts));
                        });
                }

                let footer = c.mount_box(
                    col,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .justify_end()
                        .gap(px(6.0), px(0.0)),
                    VisualStyle::default(),
                );
                let cancel_act = Rc::clone(&actions);
                Button::new(lang.text("common.cancel"))
                    .tone(ButtonTone::Default)
                    .size(ControlSize::Sm)
                    .mount_with(c, footer, move || {
                        cancel_act.borrow_mut().push(GoToAction::Dismiss);
                    });
                let ok_submit = Rc::clone(&submit_fn);
                Button::new(lang.text("common.confirm"))
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .mount_with(c, footer, move || {
                        (ok_submit.borrow_mut())();
                    });

                captured_out.set(Some((date_input, time_input, error_node)));
            },
            Some(Box::new(move |_, _| {
                dis_act.borrow_mut().push(GoToAction::Dismiss);
            })),
        );

    let (date_input, time_input, error_node) = captured.get()?;
    let _ = ctx.window.focus_node(date_input, false);

    Some(GoToPopoverHandle {
        popover,
        date_input,
        time_input,
        error_node,
        offset,
    })
}

pub fn format_preset_label_date(ts_ms: i64, offset: UtcOffset) -> (SmolStr, SmolStr) {
    format_date_time_inputs(ts_ms, offset)
}

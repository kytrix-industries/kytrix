use std::{cell::Cell, rc::Rc};

use ui::{
    color::Color,
    controls::{
        button::{
            Button, ButtonTone, IconButton, IconButtonStyle, IconTintColors, SegmentedControl,
            SegmentedOption,
        },
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader, ProgressBar, RatioBar, Spinner,
        },
        forms::{FormField, Kbd, SectionCard, SettingRow},
        pane::{FloatingCanvasToolbar, PaneFooter, PaneHeader, PaneToolbar},
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, RadioCard, RadioGroup, RadioOption, Switch},
    },
    error::NodeError,
    event::{KeyCode, Modifiers},
    finance::{
        metric::{FeedStatus, FeedStatusPill},
        mode_glyph::{MarketModeGlyph, MarketModeGlyphKind},
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::IconName,
        interactive::{
            OverlayDirection, OverlayTransition, attach_input_motion, attach_row_motion,
            wire_click_handler,
        },
        surface::CanvasRoot,
    },
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{ControlSize, MarketColorScheme, Theme, ThemeConfig},
};

#[test]
fn button_icon_button_checkbox_switch_radio_controls_exhaustive() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "controls-inputs",
            LogicalSize::new(px(640.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let clicks = Rc::new(Cell::new(0u32));
    let cb_toggles = Rc::new(Cell::new(0u32));
    let sw_toggles = Rc::new(Cell::new(0u32));
    let (mut buy_btn, mut disabled_btn, mut cb, mut sw, mut rg, rc, mut ib, mut ib_tint) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(6.0)),
        );

        let c1 = Rc::clone(&clicks);
        let buy_btn = Button::new("Buy")
            .tone(ButtonTone::Buy)
            .size(ControlSize::Md)
            .leading_icon(IconName::Check)
            .trailing_icon(IconName::ChevronRight)
            .tabular(true)
            .mount_with(&mut ctx, root, move || c1.set(c1.get() + 1));

        let c2 = Rc::clone(&clicks);
        let disabled_btn =
            Button::new("Disabled")
                .disabled(true)
                .mount_with(&mut ctx, root, move || c2.set(c2.get() + 100));

        for tone in [
            ButtonTone::Default,
            ButtonTone::Primary,
            ButtonTone::Secondary,
            ButtonTone::Sell,
            ButtonTone::Danger,
            ButtonTone::Ghost,
        ] {
            Button::new("Tone")
                .tone(tone)
                .size(ControlSize::Xs)
                .active(true)
                .full_width(true)
                .mount(&mut ctx, root);
        }

        let ib = IconButton::new(IconName::Settings, "Settings")
            .style(IconButtonStyle::Surface)
            .active(true)
            .tooltip("Settings")
            .mount_with(&mut ctx, root, || {});

        let ib_tint = IconButton::new(IconName::Close, "Close")
            .style(IconButtonStyle::TintOnly)
            .tint_colors(IconTintColors::accent(&theme))
            .disabled(true)
            .mount(&mut ctx, root);
        let _ = (
            IconTintColors::neutral(&theme),
            IconTintColors::muted(&theme),
            IconTintColors::danger(&theme),
        );

        let cbt = Rc::clone(&cb_toggles);
        let cb = Checkbox::new("Agree", CheckState::Unchecked)
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, move || cbt.set(cbt.get() + 1));
        Checkbox::new("Indet", CheckState::Indeterminate)
            .size(ControlSize::Md)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});

        let swt = Rc::clone(&sw_toggles);
        let sw = Switch::new(false)
            .label("Turbo")
            .size(ControlSize::Xs)
            .mount_with(&mut ctx, root, move || swt.set(swt.get() + 1));
        Switch::new(true)
            .size(ControlSize::Md)
            .disabled(true)
            .mount_with(&mut ctx, root, || {});

        let rg = RadioGroup::new(
            vec![
                RadioOption::new("m1", "Limit").description("Maker"),
                RadioOption::new("m2", "Market").disabled(true),
                RadioOption::new("m3", "Stop"),
            ],
            Some(0),
        )
        .horizontal(true)
        .mount_with(&mut ctx, root, |_| {});

        let rc = RadioCard::new("Pro")
            .description("Low fee")
            .selected(false)
            .mount_with(&mut ctx, root, || {});
        (buy_btn, disabled_btn, cb, sw, rg, rc, ib, ib_tint)
    };
    let _ = app.step_window(wid, 16.0).expect("init");

    let br = app
        .window(wid)
        .expect("w")
        .node_rect(buy_btn.root())
        .expect("br");
    app.click(wid, br.center().x.0, br.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("click buy");
    assert_eq!(clicks.get(), 1);

    let dr = app
        .window(wid)
        .expect("w")
        .node_rect(disabled_btn.root())
        .expect("dr");
    app.click(wid, dr.center().x.0, dr.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("click disabled");
    assert_eq!(clicks.get(), 1);

    {
        let w = app.window_mut(wid).expect("w");
        let _ = (
            buy_btn.label_node(),
            buy_btn.tone(),
            buy_btn.active(),
            buy_btn.disabled(),
            buy_btn.loading(),
            ib.button(),
            ib.icon_node(),
            ib.nodes(),
            ib.disabled(),
            ib.loading(),
            ib.active(),
            ib.icon(),
        );
        assert!(buy_btn.set_label(w, "Confirm Buy"));
        assert!(buy_btn.set_tone(w, ButtonTone::Primary, &theme));
        assert!(buy_btn.set_active(w, true, &theme));
        assert!(buy_btn.set_loading(w, true, &theme));
        assert!(buy_btn.set_loading(w, false, &theme));
        assert!(disabled_btn.set_disabled(w, false, &theme));

        assert!(ib.set_icon(w, IconName::Check, &theme));
        assert!(ib.set_active(w, false, &theme));
        assert!(ib.set_tone(w, ButtonTone::Primary, &theme));
        assert!(ib.set_loading(w, true, &theme));
        assert!(ib.set_loading(w, false, &theme));
        assert!(ib_tint.set_disabled(w, false, &theme));
    }

    let cbr = app
        .window(wid)
        .expect("w")
        .node_rect(cb.root())
        .expect("cbr");
    app.click(wid, cbr.center().x.0, cbr.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("cb click");
    assert_eq!(cb_toggles.get(), 1);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(cb.set_state(w, CheckState::Checked, &theme));
        assert!(cb.set_state(w, CheckState::Indeterminate, &theme));
        assert!(cb.set_disabled(w, true, &theme));
        assert!(cb.disabled());
        let _ = (cb.box_node(), cb.check_node(), cb.dash_node());
    }

    let swr = app
        .window(wid)
        .expect("w")
        .node_rect(sw.root())
        .expect("swr");
    app.click(wid, swr.center().x.0, swr.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("sw click");
    assert_eq!(sw_toggles.get(), 1);
    {
        let w = app.window_mut(wid).expect("w");
        assert!(sw.set_checked(w, true, &theme));
        assert!(sw.set_disabled(w, true, &theme));
        assert!(sw.disabled());
        let _ = (sw.track(), sw.thumb());
    }
    for _ in 0..20 {
        let _ = app.step_window(wid, 16.0).expect("sw settle");
    }
    assert!(sw.checked());

    {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(rg.selected(), Some(0));
        assert!(rg.set_selected(w, Some(2), &theme));
        assert!(rg.set_disabled(w, true, &theme));
        assert!(rg.disabled());
        let dead = rc.root();
        w.remove_node(dead);
        assert!(!buy_btn.set_disabled(w, false, &theme) || !w.is_alive(dead));
    }
}

#[test]
fn segmented_tab_bar_display_badges_forms_pane_glyph_and_brand_loader() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "segmented-tabs-forms",
            LogicalSize::new(px(720.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });
    let (
        seg_xs,
        seg_sm,
        mut seg_md,
        mut tabs,
        mut badge,
        mut alert,
        mut prog,
        mut ratio,
        mut field,
        mut glyph,
        loader,
    ) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(6.0)),
        );

        let (_hdr_root, hdr_left, _hdr_right) = PaneHeader::new()
            .title("Terminal")
            .icon(IconName::Settings)
            .bottom_divider(true)
            .mount(&mut ctx, root);
        let tabs = TabBar::new(
            vec![
                TabItem::new("orders", "Orders"),
                TabItem::new("trades", "Trades"),
                TabItem::new("bal", "Balances"),
            ],
            0,
        )
        .flush_bottom(true)
        .mount_with(&mut ctx, hdr_left, |_| {});
        PaneToolbar::default();
        PaneFooter::default();
        let fct = FloatingCanvasToolbar::default()
            .inset_x(px(8.0))
            .inset_y(px(8.0))
            .mount(&mut ctx, root);
        assert!(ctx.window.is_alive(fct));

        let seg_xs = SegmentedControl::new(
            vec![
                SegmentedOption::icon("1m", IconName::Clock, "1m").tooltip("1m"),
                SegmentedOption::new("5m", "5m"),
            ],
            0,
        )
        .size(ControlSize::Xs)
        .mount_with(&mut ctx, root, |_| {});
        let seg_sm = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .size(ControlSize::Sm)
        .mount(&mut ctx, root);
        let seg_md = SegmentedControl::new(
            vec![
                SegmentedOption::new("x", "X"),
                SegmentedOption::new("y", "Y"),
                SegmentedOption::new("z", "Z"),
            ],
            0,
        )
        .size(ControlSize::Md)
        .mount_with(&mut ctx, root, |_| {});
        SegmentedControl::new(vec![SegmentedOption::new("c1", "C1")], 0).mount_custom_with(
            &mut ctx,
            root,
            |ctx, slot, _, _| ctx.mount_box(slot, LayoutStyle::default(), Default::default()),
            |_| {},
        );

        let badge = Badge::new("LIVE")
            .tone(BadgeTone::Success)
            .live_dot(true)
            .tabular(true)
            .mount(&mut ctx, root);
        for t in [
            BadgeTone::Neutral,
            BadgeTone::Accent,
            BadgeTone::Warning,
            BadgeTone::Danger,
            BadgeTone::Info,
        ] {
            Badge::new("T").tone(t).mount(&mut ctx, root);
        }
        let prog = ProgressBar::new(0.65)
            .height(px(6.0))
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, root);
        let ratio = RatioBar::new(0.6).height(px(6.0)).mount(&mut ctx, root);
        Spinner::new(px(16.0))
            .color(Color::WHITE)
            .mount(&mut ctx, root);
        let alert = AlertBanner::new("Margin", AlertTone::Warning)
            .detail("Check collateral")
            .mount(&mut ctx, root);
        for t in [AlertTone::Info, AlertTone::Success, AlertTone::Danger] {
            AlertBanner::new("A", t).mount(&mut ctx, root);
        }
        Kbd::new("Ctrl+K").mount(&mut ctx, root);

        let sec = SectionCard::new()
            .title("Sec")
            .description("Desc")
            .padding(LogicalEdges::all(px(8.0)))
            .gap(px(6.0))
            .mount(&mut ctx, root);
        let (_srow, _slot) = SettingRow::new("Opt")
            .description("Help")
            .control_width(px(100.0))
            .mount_with(&mut ctx, sec, |_, _| {});
        let (field, _) = FormField::new("Field")
            .required(true)
            .helper("Helper text")
            .error("Err text")
            .mount_with(&mut ctx, sec, |ctx, slot| {
                ctx.mount_box(slot, LayoutStyle::default(), Default::default())
            });
        let _ = (field.root(), field.slot());

        for st in [
            FeedStatus::Connected {
                latency_ms: 12,
                hz: 60,
            },
            FeedStatus::Reconnecting { attempt: 1, max: 5 },
            FeedStatus::Stale,
            FeedStatus::Disconnected,
        ] {
            FeedStatusPill::new(st).mount(&mut ctx, root);
        }

        let glyph = MarketModeGlyph::new(MarketModeGlyphKind::OrderBookBoth)
            .active(true)
            .mount(&mut ctx, root);
        for kind in [
            MarketModeGlyphKind::StreamUnified,
            MarketModeGlyphKind::StreamSplit,
            MarketModeGlyphKind::UpOnly,
            MarketModeGlyphKind::DownOnly,
        ] {
            MarketModeGlyph::new(kind)
                .active(false)
                .mount(&mut ctx, root);
        }

        let loader = BrandLoader::new(px(10.0)).mount(&mut ctx, root);
        assert!(matches!(
            ctx.window
                .create_box(loader, LayoutStyle::default(), Default::default()),
            Err(NodeError::LeafParent)
        ));
        (
            seg_xs, seg_sm, seg_md, tabs, badge, alert, prog, ratio, field, glyph, loader,
        )
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window(wid).expect("w");
        assert_eq!(w.node_rect(seg_xs.root()).expect("xs").size.height.0, 24.0);
        assert_eq!(w.node_rect(seg_sm.root()).expect("sm").size.height.0, 28.0);
        assert_eq!(w.node_rect(seg_md.root()).expect("md").size.height.0, 32.0);
        assert!(w.node_rect(loader).expect("loader").size.width.0 >= 16.0);
        assert_eq!(glyph.kind(), MarketModeGlyphKind::OrderBookBoth);
        assert!(glyph.active());
        assert_eq!(field.error(), Some("Err text"));
    }

    {
        let w = app.window_mut(wid).expect("w");
        assert!(!seg_md.disabled());
        assert_eq!(seg_md.buttons().len(), 3);
        let _ = w.focus_node(seg_md.buttons()[0], true);
        let mut ictx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let interactive_box = ictx.mount_box(
            ictx.root(),
            LayoutStyle::default().size(px(20.0), px(20.0)),
            Default::default(),
        );
        attach_row_motion(&mut ictx, interactive_box, Color::TRANSPARENT, false);
        attach_row_motion(&mut ictx, interactive_box, Color::hex(0x111111), true);
        attach_input_motion(
            &mut ictx,
            interactive_box,
            Color::hex(0x111111),
            Color::hex(0x222222),
            true,
            true,
        );
        wire_click_handler(&mut ictx, interactive_box, true, || {});
        wire_click_handler(&mut ictx, interactive_box, false, || {});
        let ov_box = ictx.mount_box(
            ictx.root(),
            LayoutStyle::default().size(px(20.0), px(20.0)),
            Default::default(),
        );
        OverlayTransition::animate_enter(&mut ictx, ov_box, OverlayDirection::FromLeft);
        OverlayTransition::animate_enter(&mut ictx, ov_box, OverlayDirection::FromRight);
        ictx.window.remove_node(ov_box);
        OverlayTransition::animate_exit_and_remove(
            ictx.window,
            ov_box,
            &theme,
            OverlayDirection::Center,
        );
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(wid, KeyCode::ArrowLeft, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    app.key_tap(wid, KeyCode::Tab, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("roving keys");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(seg_md.set_selected(w, 1, &theme));
        assert!(!seg_md.set_selected(w, 1, &theme));
        assert!(seg_md.set_selected(w, 99, &theme));
        assert_eq!(seg_md.selected(), 2);
        assert!(seg_md.set_disabled(w, true, &theme));
        assert!(seg_md.disabled());

        assert_eq!(tabs.tabs().len(), 3);
        assert_eq!(tabs.active(), 0);
        assert!(tabs.set_active(w, 1, &theme));
        assert!(tabs.set_disabled(w, true, &theme));
        assert!(tabs.disabled());

        badge.set_content(w, "OFFLINE", BadgeTone::Danger, &theme);
        let _ = badge.tone();
        alert.set_content(w, AlertTone::Success, "Ok", Some("All good".into()), &theme);
        let _ = (alert.root(), alert.tone());
        assert!(prog.set_value(w, 0.9));
        let _ = (prog.root(), prog.value());
        assert!(ratio.set_ratio(w, f32::NAN));
        let _ = (ratio.root(), ratio.up_ratio());
        field.set_error(w, None, &theme);
        field.set_helper(w, Some("Updated".into()), &theme);
        field.set_helper(w, None, &theme);
        assert!(glyph.sync(w, &theme, false));
        let _ = glyph.node();
    }
    app.key_tap(wid, KeyCode::ArrowRight, Modifiers::empty());
    app.key_tap(wid, KeyCode::Home, Modifiers::empty());
    app.key_tap(wid, KeyCode::End, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("key");
}

#[test]
fn kbd_handle_updates_active_keys_and_theme_in_place() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "kbd-handle",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let p = theme.palette;
    let mut handle = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row());
        Kbd::new("Shift").mount_handle(&mut ctx, root)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.is_alive(handle.node()));
        assert!(w.is_alive(handle.label_node()));
        let vis0 = w.visual_style(handle.node()).expect("vis0");
        assert_eq!(vis0.background, p.control_subtle);
        assert_eq!(vis0.border.width, px(1.0));
        assert_eq!(vis0.border.color, p.border_default);
        assert_eq!(vis0.corner_radius.top_left, theme.radius.base);
        let txt0 = w.text_content(handle.label_node()).expect("txt0");
        assert_eq!(txt0.text, "Shift");
        assert_eq!(
            txt0.style_override.as_ref().expect("style0").color,
            p.text_secondary
        );

        handle.set_active(w, false, &theme);
        let vis_noop = w.visual_style(handle.node()).expect("vis_noop");
        assert_eq!(vis_noop.background, p.control_subtle);

        handle.set_active(w, true, &theme);
        let vis_act = w.visual_style(handle.node()).expect("vis_act");
        assert_eq!(vis_act.background, p.accent_soft);
        assert_eq!(vis_act.border.width, px(1.0));
        assert_eq!(vis_act.border.color, p.accent_border);
        let txt_act = w.text_content(handle.label_node()).expect("txt_act");
        assert_eq!(
            txt_act.style_override.as_ref().expect("style_act").color,
            p.accent
        );

        handle.set_active(w, true, &theme);
        handle.set_keys(w, "Ctrl+Shift");
        assert_eq!(
            w.text_content(handle.label_node()).expect("keys").text,
            "Ctrl+Shift"
        );

        let asia = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::Asia,
            reduce_motion: false,
        });
        handle.refresh_theme(w, &asia);
        assert_eq!(
            w.visual_style(handle.node()).expect("vis_asia").background,
            asia.palette.accent_soft
        );

        handle.set_active(w, false, &theme);
        let vis_rest = w.visual_style(handle.node()).expect("vis_rest");
        assert_eq!(vis_rest.background, p.control_subtle);
        assert_eq!(vis_rest.border.color, p.border_default);
        assert_eq!(
            w.text_content(handle.label_node())
                .expect("txt_rest")
                .style_override
                .as_ref()
                .expect("style_rest")
                .color,
            p.text_secondary
        );

        w.remove_node(handle.node());
        handle.refresh_theme(w, &theme);
    }
}

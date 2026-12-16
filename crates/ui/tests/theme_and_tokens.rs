use std::sync::Arc;

use ui::{
    controls::{
        button::Button,
        overlay::{ModalPreset, ModalShell, Popover},
        tooltip::Tooltip,
    },
    event::{InputKind, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
        surface::CanvasRoot,
    },
    math::{CornerRadii, LogicalPoint, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::LayoutStyle,
    theme::{
        ControlSize, IconSize, MarketColorScheme, SurfaceRole, Theme, ThemeConfig, ThemeSignal,
        blend_over, relative_luminance, wcag_contrast_ratio,
    },
};

#[test]
fn graphite_titanium_contrast_gate_across_all_configurations() {
    let schemes = [MarketColorScheme::International, MarketColorScheme::Asia];

    for market_scheme in schemes {
        let theme = Theme::from_config(ThemeConfig {
            market_scheme,
            reduce_motion: false,
        });
        let p = &theme.palette;
        let eff_panel = blend_over(p.glass_panel, p.canvas);
        let eff_floating = blend_over(p.glass_floating, p.canvas);
        let eff_modal = blend_over(p.glass_modal, p.canvas);
        let eff_input = p.input_well;

        assert!(
            relative_luminance(eff_panel) > relative_luminance(p.canvas),
            "{market_scheme:?}: GlassPanel luminance must stay separated above Canvas"
        );

        let primary_panel_cr = wcag_contrast_ratio(p.text_primary, eff_panel);
        let primary_input_cr = wcag_contrast_ratio(p.text_primary, eff_input);
        let secondary_cr = wcag_contrast_ratio(p.text_secondary, eff_panel);
        let up_cr = wcag_contrast_ratio(p.market_up, eff_panel);
        let down_cr = wcag_contrast_ratio(p.market_down, eff_panel);
        let accent_btn_cr = wcag_contrast_ratio(p.on_accent, p.accent);
        let accent_text_cr = wcag_contrast_ratio(p.accent, eff_panel);
        let floating_cr = wcag_contrast_ratio(p.text_primary, eff_floating);
        let modal_cr = wcag_contrast_ratio(p.text_primary, eff_modal);

        assert!(
            primary_panel_cr >= 10.0,
            "panel text_primary contrast {primary_panel_cr:.2} < 10.0"
        );
        assert!(
            primary_input_cr >= 10.0,
            "input_well text_primary contrast {primary_input_cr:.2} < 10.0"
        );
        assert!(
            floating_cr >= 10.0,
            "glass_floating text_primary contrast {floating_cr:.2} < 10.0"
        );
        assert!(
            modal_cr >= 10.0,
            "glass_modal text_primary contrast {modal_cr:.2} < 10.0"
        );
        assert!(
            secondary_cr >= 4.5,
            "text_secondary contrast {secondary_cr:.2} < 4.5"
        );
        assert!(
            up_cr >= 4.5,
            "{market_scheme:?}: market_up contrast {up_cr:.2} < 4.5"
        );
        assert!(
            down_cr >= 4.5,
            "{market_scheme:?}: market_down contrast {down_cr:.2} < 4.5"
        );
        assert!(
            accent_btn_cr >= 7.0,
            "on_accent contrast {accent_btn_cr:.2} < 7.0"
        );
        assert!(
            accent_text_cr >= 4.5,
            "accent text contrast {accent_text_cr:.2} < 4.5"
        );
    }
}

#[test]
fn radii_quantum_grid_and_surface_blur_discipline() {
    let theme = Theme::dark();

    assert_eq!(theme.radius.none, px(0.0));
    assert_eq!(theme.radius.base, px(4.0));
    assert_eq!(theme.radius.pill, px(999.0));

    assert_eq!(theme.chrome.status_bar, px(24.0));
    assert_eq!(theme.chrome.pane_footer, px(28.0));
    assert_eq!(theme.chrome.pane_header, px(32.0));
    assert_eq!(theme.chrome.pane_toolbar, px(32.0));
    assert_eq!(theme.chrome.titlebar, px(40.0));
    assert_eq!(theme.chrome.modal_header, px(44.0));
    assert_eq!(theme.chrome.modal_footer, px(48.0));
    assert_eq!(theme.chrome.row_height, px(28.0));
    assert_eq!(theme.chrome.compact_row_height, px(24.0));
    assert_eq!(ControlSize::Xs.height(), px(24.0));
    assert_eq!(ControlSize::Sm.height(), px(28.0));
    assert_eq!(ControlSize::Md.height(), px(32.0));
    assert_eq!(IconSize::Xs.px(), px(12.0));
    assert_eq!(IconSize::Sm.px(), px(16.0));
    assert_eq!(IconSize::Md.px(), px(20.0));
    assert_eq!(IconSize::Lg.px(), px(24.0));

    assert_eq!(
        theme.surface_visual(SurfaceRole::FlatRow).backdrop_blur,
        px(0.0)
    );
    let section_vis = theme.surface_visual(SurfaceRole::SectionCard);
    assert_eq!(section_vis.backdrop_blur, px(0.0));
    assert!(section_vis.shadow.is_none());
    assert_eq!(section_vis.border.width, px(1.0));

    let input_vis = theme.surface_visual(SurfaceRole::InputWell);
    assert_eq!(input_vis.backdrop_blur, px(0.0));
    assert!(input_vis.shadow.is_none());
    assert_eq!(input_vis.border.width, px(1.0));

    let control_vis = theme.surface_visual(SurfaceRole::Control);
    assert_eq!(
        control_vis.backdrop_blur,
        px(0.0),
        "L3 interior controls must not use backdrop blur"
    );
    assert!(control_vis.shadow.is_none());
    assert!(control_vis.gradient.is_none());
    assert_eq!(control_vis.border.width, px(1.0));

    let panel_vis = theme.surface_visual(SurfaceRole::GlassPanel);
    assert_eq!(panel_vis.backdrop_blur, px(20.0));
    assert!(panel_vis.shadow.is_none());
    assert!(panel_vis.gradient.is_none());
    assert_eq!(panel_vis.border.width, px(0.0));

    let tip_style = theme.tooltip_style();
    assert_eq!(tip_style.background, theme.palette.glass_floating);
    assert_eq!(tip_style.corner_radius, theme.radius.base);
    assert_eq!(tip_style.backdrop_blur, px(32.0));
    assert_eq!(tip_style.shadow, theme.palette.shadow_tooltip);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "borderless-glass-surfaces",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");
    let (pop_panel, modal_panel, tip_target) = {
        let w = app.window_mut(win).expect("win");
        w.set_reduce_motion(true);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let anchor = Button::new("Anchor").mount(&mut ctx, root).root();
        let tip_btn = Button::new("TipTarget").mount(&mut ctx, root).root();
        Tooltip::plain("Borderless tooltip").attach(&mut ctx, tip_btn);
        let pop =
            Popover::new()
                .animate_enter(false)
                .open_anchored(&mut ctx, anchor, |_, _| {}, None);
        let modal = ModalShell::new("Borderless Modal")
            .preset(ModalPreset::Confirm)
            .animate_enter(false)
            .mount(&mut ctx, None);
        (pop.panel(), modal.panel(), tip_btn)
    };
    app.step_window(win, 16.0).expect("layout");
    {
        let w = app.window(win).expect("win");
        let floating_vis = w.visual_style(pop_panel).expect("floating vis");
        assert_eq!(floating_vis.backdrop_blur, px(32.0));
        assert_eq!(floating_vis.border.width, px(0.0));
        assert_eq!(floating_vis.shadow, Some(theme.palette.shadow_floating));

        let modal_vis = w.visual_style(modal_panel).expect("modal vis");
        assert_eq!(modal_vis.backdrop_blur, px(36.0));
        assert_eq!(modal_vis.border.width, px(0.0));
        assert_eq!(modal_vis.shadow, Some(theme.palette.shadow_modal));
    }
    app.key_tap(win, ui::event::KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close modal");
    app.key_tap(win, ui::event::KeyCode::Escape, Modifiers::empty());
    app.step_window(win, 16.0).expect("close popover");
    let tip_rect = app.window(win).expect("win").node_screen_rect(tip_target);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(tip_rect.origin.x.0 + tip_rect.size.width.0 * 0.5),
                px(tip_rect.origin.y.0 + tip_rect.size.height.0 * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 600.0).expect("show tooltip");
    {
        let w = app.window(win).expect("win");
        let (anchor, tip_root) = w.active_tooltip().expect("active tooltip");
        assert_eq!(anchor, tip_target);
        let tip_vis = w.visual_style(tip_root).expect("tooltip vis");
        assert_eq!(tip_vis.border.width, px(0.0));
        assert_eq!(tip_vis.backdrop_blur, px(32.0));
        assert_eq!(tip_vis.corner_radius, CornerRadii::all(theme.radius.base));
        assert_eq!(tip_vis.shadow, Some(theme.palette.shadow_tooltip));
    }
}

#[test]
fn market_color_scheme_swap_and_reactive_theme_signal() {
    let mut rt = ReactiveRuntime::new();
    let sig = ThemeSignal::new(&mut rt, ThemeConfig::default());
    let intl = sig.get(&mut rt);
    sig.toggle_market_scheme(&mut rt);
    let asia = sig.get(&mut rt);
    assert_eq!(intl.palette.market_up, asia.palette.market_down);
    assert_eq!(intl.palette.market_down, asia.palette.market_up);
    assert_eq!(intl.palette.success, asia.palette.success);
    assert_eq!(intl.palette.warning, asia.palette.warning);
    assert_eq!(intl.palette.danger, asia.palette.danger);
    assert_eq!(intl.palette.info, asia.palette.info);
}

#[test]
fn financial_formatters_and_trailing_zero_split() {
    assert_eq!(format_price(94284.5, 2).as_str(), "94,284.50");
    assert_eq!(format_price(-1234567.89, 2).as_str(), "-1,234,567.89");
    assert_eq!(format_signed_delta(12.5, 2).as_str(), "+12.50");
    assert_eq!(format_percent(-1.14, 2, true).as_str(), "-1.14%");
    assert_eq!(format_compact_volume(4_820_000_000.0).as_str(), "4.82B");
}

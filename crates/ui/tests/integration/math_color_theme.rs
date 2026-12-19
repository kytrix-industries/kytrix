use std::sync::Arc;

use ui::{
    app::App,
    color::Color,
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
    },
    math::{CornerRadii, LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::FontFamilyRole,
    theme::{
        ControlSize, FLOATING_BACKDROP_BLUR_PX, IconSize, MODAL_BACKDROP_BLUR_PX,
        MarketColorScheme, PANEL_BACKDROP_BLUR_PX, SurfaceRole, TextRole, Theme, ThemeConfig,
        ThemeSignal, blend_over, relative_luminance, wcag_contrast_ratio,
    },
};

#[test]
fn graphite_titanium_wcag_contrast_and_decoupled_semantics() {
    for scheme in [MarketColorScheme::International, MarketColorScheme::Asia] {
        let theme = Theme::from_config(ThemeConfig {
            market_scheme: scheme,
            reduce_motion: false,
        });
        let p = &theme.palette;
        let eff_panel = blend_over(p.glass_panel, p.canvas);
        let eff_card = blend_over(p.section_card, eff_panel);
        let eff_input = blend_over(p.input_well, eff_panel);
        let eff_control = blend_over(p.control, eff_panel);
        let glass_floating = blend_over(p.glass_floating, p.canvas);
        let glass_modal = blend_over(p.glass_modal, p.canvas);

        assert!(wcag_contrast_ratio(p.text_primary, eff_panel) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, eff_card) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, eff_input) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, eff_control) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, glass_floating) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_primary, glass_modal) >= 10.0);
        assert!(wcag_contrast_ratio(p.text_secondary, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.market_up, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.market_down, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.on_accent, p.accent) >= 7.0);
        assert!(wcag_contrast_ratio(p.accent, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.success, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.danger, eff_panel) >= 4.5);
        assert!(wcag_contrast_ratio(p.warning, eff_panel) >= 4.5);

        for (i, group) in p.follow_groups.iter().enumerate() {
            assert!(
                wcag_contrast_ratio(group.foreground, eff_panel) >= 4.5,
                "follow_groups[{i}] contrast below 4.5"
            );
        }
    }

    let intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: false,
    });
    let asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });
    assert_eq!(intl.palette.success, asia.palette.success);
    assert_eq!(intl.palette.danger, asia.palette.danger);
    assert_eq!(intl.palette.market_up, asia.palette.market_down);
    assert_eq!(intl.palette.market_down, asia.palette.market_up);
}

#[test]
fn theme_surface_roles_radii_chrome_and_circadian_palettes() {
    let theme = Theme::dark();
    let p = &theme.palette;
    assert_eq!(p.chart_series.len(), 6);
    assert_eq!(p.sentiment_scale.len(), 5);
    assert_eq!(p.severity_scale.len(), 4);
    assert_ne!(p.map_palette.ocean, p.map_palette.land);

    assert_eq!(
        theme.surface_visual(SurfaceRole::Canvas).backdrop_blur.0,
        0.0
    );
    assert_eq!(
        theme
            .surface_visual(SurfaceRole::GlassPanel)
            .backdrop_blur
            .0,
        PANEL_BACKDROP_BLUR_PX
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::GlassPanel).border.width.0,
        0.0
    );
    assert_eq!(
        theme
            .surface_visual(SurfaceRole::SectionCard)
            .border
            .width
            .0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::InputWell).border.width.0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::Control).border.width.0,
        0.0
    );
    assert_eq!(FLOATING_BACKDROP_BLUR_PX, 32.0);
    assert_eq!(MODAL_BACKDROP_BLUR_PX, 36.0);
    assert_eq!(
        theme
            .surface_visual(SurfaceRole::SectionCard)
            .backdrop_blur
            .0,
        0.0
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::Control).backdrop_blur.0,
        0.0
    );

    assert_eq!(theme.radius.none.0, 0.0);
    assert_eq!(theme.radius.base.0, 4.0);
    assert!(theme.radius.pill.0 >= 999.0);

    assert_eq!(ControlSize::Xs.height().0, 24.0);
    assert_eq!(ControlSize::Sm.height().0, 28.0);
    assert_eq!(ControlSize::Md.height().0, 32.0);
    assert_eq!(IconSize::Xs.px().0, 12.0);
    assert_eq!(IconSize::Sm.px().0, 16.0);
    assert_eq!(IconSize::Md.px().0, 20.0);
    assert_eq!(IconSize::Lg.px().0, 24.0);

    assert_eq!(theme.chrome.titlebar.0 % 4.0, 0.0);
    assert_eq!(theme.chrome.row_height.0 % 4.0, 0.0);

    let day = theme.circadian_backdrop(720.0);
    let eve = theme.circadian_backdrop(1140.0);
    let night = theme.circadian_backdrop(60.0);
    assert_ne!(day.spotlight.color, night.spotlight.color);
    assert_ne!(eve.spotlight.color, night.spotlight.color);
    let nan_blend = theme.circadian_backdrop(f32::NAN);
    assert!(nan_blend.frost.top_rim.is_finite());
}

#[test]
fn text_roles_spec_and_theme_signal_swap() {
    let theme = Theme::dark();
    let roles = [
        (
            TextRole::DisplayKpi,
            20.0,
            600,
            1.2,
            FontFamilyRole::Mono,
            true,
        ),
        (
            TextRole::ModalTitle,
            15.0,
            600,
            1.3,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::SectionTitle,
            13.0,
            600,
            1.3,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::PanelTitle,
            12.0,
            600,
            1.25,
            FontFamilyRole::Sans,
            false,
        ),
        (TextRole::Body, 12.0, 400, 1.4, FontFamilyRole::Sans, false),
        (
            TextRole::ControlLabel,
            12.0,
            500,
            1.25,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::CompactLabel,
            11.0,
            500,
            1.25,
            FontFamilyRole::Sans,
            false,
        ),
        (
            TextRole::Numeric,
            12.0,
            400,
            1.25,
            FontFamilyRole::Mono,
            true,
        ),
        (
            TextRole::NumericCompact,
            11.0,
            400,
            1.2,
            FontFamilyRole::Mono,
            true,
        ),
        (TextRole::Meta, 11.0, 400, 1.3, FontFamilyRole::Sans, false),
        (TextRole::Code, 12.0, 400, 1.35, FontFamilyRole::Mono, true),
        (
            TextRole::DisplayStage,
            32.0,
            600,
            1.15,
            FontFamilyRole::Sans,
            true,
        ),
    ];
    for (role, size, weight, lh, family_role, tabular) in roles {
        let spec = theme.text_style(role, theme.palette.text_primary);
        assert_eq!(spec.font_size.0, size, "role {role:?} size");
        assert_eq!(spec.font_weight, weight, "role {role:?} weight");
        assert!(
            (spec.line_height - lh).abs() < 0.05,
            "role {role:?} line_height"
        );
        assert_eq!(spec.family_role, family_role, "role {role:?} family_role");
        assert_eq!(spec.tabular_nums, tabular, "role {role:?} tabular");
    }

    let mut app = App::new();
    let wid = app.create_window(
        "theme-sig",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut rt = ReactiveRuntime::new();
    let sig = ThemeSignal::new(&mut rt, ThemeConfig::default());
    assert_eq!(
        sig.get_untracked(&rt).config.market_scheme,
        MarketColorScheme::International
    );
    sig.toggle_market_scheme(&mut rt);
    let w = app.window_mut(wid).expect("win");
    rt.flush(w);
    assert_eq!(
        sig.get_untracked(&rt).config.market_scheme,
        MarketColorScheme::Asia
    );
    let ctx_theme: Arc<Theme> = Theme::dark();
    let ctx = UiContext::new(w, Arc::clone(&ctx_theme));
    assert_eq!(ctx.theme.palette.canvas, ctx_theme.palette.canvas);
}

#[test]
fn kit_formatters_and_color_math_edge_cases() {
    assert_eq!(format_price(98432.5, 2), "98,432.50");
    assert_eq!(format_price(-0.0, 2), "0.00");
    assert_eq!(format_price(f64::NAN, 2), "--");
    assert_eq!(format_price(f64::INFINITY, 2), "--");

    assert_eq!(format_compact_volume(1_500_000_000.0), "1.50B");
    assert_eq!(format_compact_volume(2_340_000.0), "2.34M");
    assert_eq!(format_compact_volume(-0.0), "0.00");
    assert_eq!(format_compact_volume(f64::NAN), "--");
    assert_eq!(format_compact_volume(f64::NEG_INFINITY), "--");

    assert_eq!(format_percent(12.345, 2, false), "12.35%");
    assert_eq!(format_percent(3.5, 2, true), "+3.50%");
    assert_eq!(format_percent(-3.5, 2, true), "-3.50%");
    assert_eq!(format_percent(-0.0, 2, true), "0.00%");
    assert_eq!(format_percent(f64::NAN, 2, false), "--");

    assert_eq!(format_signed_delta(1234.5, 2), "+1,234.50");
    assert_eq!(format_signed_delta(f64::NAN, 2), "--");

    let c = Color::rgba8(120, 180, 240, 200);
    assert_eq!(c.lerp(c, 0.5).to_srgb_u8(), c.to_srgb_u8());
    assert!(relative_luminance(Color::WHITE) > 0.99);
    assert!(relative_luminance(Color::BLACK) < 0.01);

    let r = LogicalRect::new(px(10.0), px(20.0), px(30.0), px(40.0));
    assert_eq!(r.origin, LogicalPoint::new(px(10.0), px(20.0)));
    assert_eq!(r.size, LogicalSize::new(px(30.0), px(40.0)));
    let _ = LogicalEdges::all(px(4.0));
    let _ = CornerRadii::all(px(8.0));
}

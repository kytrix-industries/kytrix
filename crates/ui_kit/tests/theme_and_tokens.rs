use ui_core::{math::px, reactive::ReactiveRuntime};
use ui_kit::prelude::*;

#[test]
fn graphite_titanium_contrast_gate_across_all_configurations() {
    let schemes = [MarketColorScheme::International, MarketColorScheme::Asia];
    let densities = [Density::Compact, Density::Balanced, Density::Comfortable];

    for market_scheme in schemes {
        for density in densities {
            let theme = Theme::from_config(ThemeConfig {
                market_scheme,
                density,
                reduce_motion: false,
            });
            let p = &theme.palette;
            let eff_panel = blend_over(p.glass_panel, p.canvas);
            let eff_overlay = blend_over(p.glass_overlay, p.canvas);
            let eff_content = p.content;

            let primary_panel_cr = wcag_contrast_ratio(p.text_primary, eff_panel);
            let primary_content_cr = wcag_contrast_ratio(p.text_primary, eff_content);
            let secondary_cr = wcag_contrast_ratio(p.text_secondary, eff_panel);
            let up_cr = wcag_contrast_ratio(p.market_up, eff_panel);
            let down_cr = wcag_contrast_ratio(p.market_down, eff_panel);
            let accent_btn_cr = wcag_contrast_ratio(p.on_accent, p.accent);
            let accent_text_cr = wcag_contrast_ratio(p.accent, eff_panel);
            let overlay_cr = wcag_contrast_ratio(p.text_primary, eff_overlay);
            let lc = apca_lc(p.text_primary, eff_panel).abs();

            assert!(
                primary_panel_cr >= 10.0,
                "panel text_primary contrast {primary_panel_cr:.2} < 10.0"
            );
            assert!(
                primary_content_cr >= 10.0,
                "content text_primary contrast {primary_content_cr:.2} < 10.0"
            );
            assert!(
                overlay_cr >= 10.0,
                "overlay text_primary contrast {overlay_cr:.2} < 10.0"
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
            assert!(lc >= 75.0, "APCA Lc {lc:.1} < 75.0");
        }
    }
}

#[test]
fn radii_density_flat_content_and_surface_blur_discipline() {
    let theme = Theme::dark();

    assert_eq!(theme.radius.panel, px(4.0));
    assert_eq!(theme.radius.overlay, px(5.0));
    assert_eq!(theme.radius.control, px(3.0));
    assert_eq!(theme.radius.micro, px(2.0));

    assert_eq!(
        DensityMetrics::for_density(Density::Compact).row_height,
        px(22.0)
    );
    assert_eq!(
        DensityMetrics::for_density(Density::Balanced).row_height,
        px(26.0)
    );
    assert_eq!(
        DensityMetrics::for_density(Density::Comfortable).row_height,
        px(30.0)
    );

    assert!(SurfaceRole::GlassPanel.allows_backdrop_blur());
    assert!(SurfaceRole::GlassOverlay.allows_backdrop_blur());
    assert!(!SurfaceRole::Control.allows_backdrop_blur());
    assert!(!SurfaceRole::Content.allows_backdrop_blur());
    assert!(!SurfaceRole::FlatRow.allows_backdrop_blur());
    assert!(!SurfaceRole::Canvas.allows_backdrop_blur());

    assert_eq!(
        theme.surface_visual(SurfaceRole::FlatRow).backdrop_blur,
        px(0.0)
    );
    let content_vis = theme.surface_visual(SurfaceRole::Content);
    assert_eq!(content_vis.backdrop_blur, px(0.0));
    assert!(
        content_vis.inner_shadow.is_none(),
        "L2 content area must be flat with zero inner shadow"
    );
    let control_vis = theme.surface_visual(SurfaceRole::Control);
    assert_eq!(
        control_vis.backdrop_blur,
        px(0.0),
        "L3 interior controls must not use backdrop blur"
    );

    let panel_vis = theme.surface_visual(SurfaceRole::GlassPanel);
    assert!(panel_vis.backdrop_blur.value() > 0.0);
    assert!(panel_vis.shadow.is_some());
    assert!(panel_vis.inner_shadow.is_some());
    assert!(panel_vis.rim.is_some());

    let overlay_vis = theme.surface_visual(SurfaceRole::GlassOverlay);
    assert!(overlay_vis.backdrop_blur.value() > panel_vis.backdrop_blur.value());
    assert!(overlay_vis.shadow.is_some());
    assert!(overlay_vis.inner_shadow.is_some());
    assert!(overlay_vis.rim.is_some());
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
}

#[test]
fn financial_formatters_and_trailing_zero_split() {
    assert_eq!(format_price(94284.5, 2).as_str(), "94,284.50");
    assert_eq!(format_price(-1234567.89, 2).as_str(), "-1,234,567.89");
    assert_eq!(format_signed_delta(12.5, 2).as_str(), "+12.50");
    assert_eq!(format_percent(-1.14, 2, true).as_str(), "-1.14%");
    assert_eq!(format_compact_volume(4_820_000_000.0).as_str(), "4.82B");
    assert_eq!(format_funding_rate(0.0112).as_str(), "+0.0112%");

    let parts = format_quantity_split(0.00482, 8);
    assert_eq!(parts.main.as_str(), "0.00482");
    assert_eq!(parts.trailing_zeros.as_str(), "000");

    let whole = split_trailing_zeros("100.00");
    assert_eq!(whole.main.as_str(), "100.");
    assert_eq!(whole.trailing_zeros.as_str(), "00");
}

use ui_core::{math::px, reactive::ReactiveRuntime};
use ui_kit::prelude::*;

#[test]
fn obsidian_quartz_contrast_gate_across_all_configurations() {
    let appearances = [Appearance::Dark, Appearance::Light];
    let schemes = [MarketColorScheme::International, MarketColorScheme::Asia];
    let restraints = [
        GlassRestraint::Subtle,
        GlassRestraint::Standard,
        GlassRestraint::Crisp,
    ];

    for appearance in appearances {
        for market_scheme in schemes {
            for restraint in restraints {
                let theme = Theme::from_config(ThemeConfig {
                    appearance,
                    market_scheme,
                    density: Density::Balanced,
                    restraint,
                    reduce_motion: false,
                });
                let p = &theme.palette;
                let eff_panel = blend_over(p.glass_panel, p.canvas);
                let eff_overlay = blend_over(p.glass_overlay, p.canvas);

                let primary_cr = wcag_contrast_ratio(p.text_primary, eff_panel);
                let secondary_cr = wcag_contrast_ratio(p.text_secondary, eff_panel);
                let up_cr = wcag_contrast_ratio(p.market_up, eff_panel);
                let down_cr = wcag_contrast_ratio(p.market_down, eff_panel);
                let accent_cr = wcag_contrast_ratio(p.on_accent, p.accent);
                let overlay_cr = wcag_contrast_ratio(p.text_primary, eff_overlay);
                let lc = apca_lc(p.text_primary, eff_panel).abs();

                assert!(
                    primary_cr >= 10.0,
                    "{appearance:?}/{restraint:?}: text_primary contrast {primary_cr:.2} < 10.0"
                );
                assert!(
                    overlay_cr >= 10.0,
                    "{appearance:?}/{restraint:?}: overlay text_primary contrast {overlay_cr:.2} < 10.0"
                );
                assert!(
                    secondary_cr >= 4.5,
                    "{appearance:?}/{restraint:?}: text_secondary contrast {secondary_cr:.2} < 4.5"
                );
                assert!(
                    up_cr >= 4.5,
                    "{appearance:?}/{market_scheme:?}/{restraint:?}: market_up contrast {up_cr:.2} < 4.5"
                );
                assert!(
                    down_cr >= 4.5,
                    "{appearance:?}/{market_scheme:?}/{restraint:?}: market_down contrast {down_cr:.2} < 4.5"
                );
                assert!(
                    accent_cr >= 7.0,
                    "{appearance:?}/{restraint:?}: on_accent contrast {accent_cr:.2} < 7.0"
                );
                assert!(
                    lc >= 75.0,
                    "{appearance:?}/{restraint:?}: APCA Lc {lc:.1} < 75.0"
                );
            }
        }
    }
}

#[test]
fn optical_angle_radii_density_and_surface_blur_discipline() {
    let theme = Theme::dark();
    assert_eq!(OPTICAL_LIGHT_ANGLE_DEG, 120.0);
    assert_eq!(theme.palette.panel_rim.light_angle_deg, 120.0);
    assert_eq!(theme.palette.overlay_rim.light_angle_deg, 120.0);
    assert_eq!(theme.palette.control_rim.light_angle_deg, 120.0);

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
    assert!(SurfaceRole::ElevatedControl.allows_backdrop_blur());
    assert!(!SurfaceRole::FlatRow.allows_backdrop_blur());
    assert!(!SurfaceRole::Sunken.allows_backdrop_blur());
    assert!(!SurfaceRole::Canvas.allows_backdrop_blur());

    assert_eq!(
        theme.surface_visual(SurfaceRole::FlatRow).backdrop_blur,
        px(0.0)
    );
    assert_eq!(
        theme.surface_visual(SurfaceRole::Sunken).backdrop_blur,
        px(0.0)
    );
    assert!(
        theme
            .surface_visual(SurfaceRole::GlassPanel)
            .backdrop_blur
            .value()
            > 0.0
    );
    assert!(
        theme
            .surface_visual(SurfaceRole::GlassOverlay)
            .backdrop_blur
            .value()
            > theme
                .surface_visual(SurfaceRole::GlassPanel)
                .backdrop_blur
                .value()
    );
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

    sig.toggle_appearance(&mut rt);
    let light = sig.get(&mut rt);
    assert_eq!(light.config.appearance, Appearance::Light);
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

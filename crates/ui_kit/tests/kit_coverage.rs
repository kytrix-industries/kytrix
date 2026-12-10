use std::{cell::Cell, rc::Rc, sync::Arc};

use bytes::Bytes;
use ui_core::{
    animation::PropertyKind,
    color::Color,
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    resources::{DecodedImage, ImageContent, ResourceId},
    style::{LayoutStyle, VisualStyle},
};
use ui_kit::{kit::surface::SeparatorOrientation, prelude::*};

#[test]
fn theme_contrast_tokens_and_signal_full_coverage() {
    assert_eq!(
        blend_over(Color::TRANSPARENT, Color::TRANSPARENT),
        Color::TRANSPARENT
    );
    let semi = Color::srgb(1.0, 1.0, 1.0, 0.5);
    let blended = blend_over(semi, Color::BLACK);
    assert!(blended.alpha() > 0.99);

    let cr_trans = wcag_contrast_ratio(semi, Color::BLACK);
    let cr_dark_on_light = wcag_contrast_ratio(Color::BLACK, Color::WHITE);
    let cr_light_on_dark = wcag_contrast_ratio(Color::WHITE, Color::BLACK);
    assert!(cr_trans > 1.0);
    assert!((cr_dark_on_light - cr_light_on_dark).abs() < 0.01);

    let lc_dark_on_light = apca_lc(Color::BLACK, Color::WHITE);
    assert!(lc_dark_on_light > 90.0);
    let lc_light_on_dark = apca_lc(Color::WHITE, Color::BLACK);
    assert!(lc_light_on_dark < -90.0);
    let lc_low = apca_lc(Color::hex(0x404040), Color::hex(0x424242));
    assert_eq!(lc_low, 0.0);
    let lc_semi = apca_lc(
        Color::srgb(0.02, 0.02, 0.02, 0.5),
        Color::srgb(0.01, 0.01, 0.01, 1.0),
    );
    assert_eq!(lc_semi, 0.0);

    let theme = Theme::dark();
    for role in [
        SurfaceRole::Canvas,
        SurfaceRole::GlassPanel,
        SurfaceRole::GlassOverlay,
        SurfaceRole::Content,
        SurfaceRole::Control,
        SurfaceRole::FlatRow,
    ] {
        let blur = theme.backdrop_blur_for(role);
        assert_eq!(blur.value() > 0.0, role.allows_backdrop_blur());
    }
    assert_ne!(theme.market_soft(true), theme.market_soft(false));
    assert_ne!(theme.market_border(true), theme.market_border(false));
    assert_eq!(theme.series_color(0), theme.series_color(6));

    let _ = theme.radius.control_radii();
    let _ = theme.radius.panel_radii();
    let _ = theme.radius.overlay_radii();

    for density in [Density::Compact, Density::Balanced, Density::Comfortable] {
        let m = DensityMetrics::for_density(density);
        for sz in [ControlSize::Xs, ControlSize::Sm, ControlSize::Md] {
            assert!(m.control_height(sz).value() > 0.0);
            assert!(m.control_pad_x(sz).value() > 0.0);
            assert!(m.control_font_size(sz).value() > 0.0);
        }
    }
    for role in [
        TextRole::Kpi,
        TextRole::Heading,
        TextRole::PanelTitle,
        TextRole::Body,
        TextRole::Numeric,
        TextRole::Label,
        TextRole::Meta,
        TextRole::Micro,
        TextRole::Code,
    ] {
        let ts = theme.text_style(role, theme.palette.text_primary);
        assert!(ts.font_size.value() > 0.0);
    }

    let mut rt = ReactiveRuntime::new();
    let sig = ThemeSignal::new(&mut rt, ThemeConfig::default());
    assert_eq!(
        sig.get_untracked(&rt).config.market_scheme,
        MarketColorScheme::International
    );
    sig.toggle_market_scheme(&mut rt);
    assert_eq!(
        sig.get(&mut rt).config.market_scheme,
        MarketColorScheme::Asia
    );
    sig.toggle_market_scheme(&mut rt);
    assert_eq!(
        sig.get(&mut rt).config.market_scheme,
        MarketColorScheme::International
    );
}

#[test]
fn kit_formatters_all_branches_covered() {
    assert_eq!(format_price(f64::NAN, 2).as_str(), "--");
    assert_eq!(format_price(f64::INFINITY, 2).as_str(), "--");
    assert_eq!(format_price(123.0, 0).as_str(), "123");
    assert_eq!(format_price(-1234.0, 0).as_str(), "-1,234");
    assert_eq!(format_price(1234.56, 2).as_str(), "1,234.56");

    assert_eq!(format_signed_delta(f64::NAN, 2).as_str(), "--");
    assert_eq!(format_signed_delta(5.5, 1).as_str(), "+5.5");
    assert_eq!(format_signed_delta(-5.5, 1).as_str(), "-5.5");
    assert_eq!(format_signed_delta(0.0, 1).as_str(), "0.0");

    assert_eq!(format_percent(f64::NAN, 2, true).as_str(), "--");
    assert_eq!(format_percent(1.5, 2, true).as_str(), "+1.50%");
    assert_eq!(format_percent(-1.5, 2, true).as_str(), "-1.50%");
    assert_eq!(format_percent(0.0, 2, true).as_str(), "0.00%");
    assert_eq!(format_percent(2.5, 1, false).as_str(), "2.5%");

    assert_eq!(format_compact_volume(f64::NAN).as_str(), "--");
    assert_eq!(
        format_compact_volume(-2_500_000_000_000.0).as_str(),
        "-2.50T"
    );
    assert_eq!(format_compact_volume(2_500_000_000.0).as_str(), "2.50B");
    assert_eq!(format_compact_volume(2_500_000.0).as_str(), "2.50M");
    assert_eq!(format_compact_volume(2_500.0).as_str(), "2.50K");
    assert_eq!(format_compact_volume(42.5).as_str(), "42.50");

    assert_eq!(format_funding_rate(f64::NAN).as_str(), "--");
    assert_eq!(format_funding_rate(0.01).as_str(), "+0.0100%");
    assert_eq!(format_funding_rate(-0.01).as_str(), "-0.0100%");
    assert_eq!(format_funding_rate(0.0).as_str(), "0.0000%");

    let no_dot = split_trailing_zeros("100");
    assert_eq!(no_dot.main.as_str(), "100");
    assert_eq!(no_dot.trailing_zeros.as_str(), "");

    let no_zero = split_trailing_zeros("12.34");
    assert_eq!(no_zero.main.as_str(), "12.34");
    assert_eq!(no_zero.trailing_zeros.as_str(), "");

    let all_zero = split_trailing_zeros("12.00");
    assert_eq!(all_zero.main.as_str(), "12.");
    assert_eq!(all_zero.trailing_zeros.as_str(), "00");

    let part = format_quantity_split(1.25, 4);
    assert_eq!(part.main.as_str(), "1.25");
    assert_eq!(part.trailing_zeros.as_str(), "00");
}

#[test]
fn kit_context_icons_surfaces_and_interactive_full_coverage() {
    let st = InteractiveState::enabled()
        .with_disabled(true)
        .with_selected(true)
        .with_focused(true)
        .with_invalid(true);
    assert!(st.disabled && st.selected && st.focused && st.invalid);

    for sz in 10u32..30u32 {
        for &name in &IconName::ALL {
            let img = Icon::new(name)
                .size(px(sz as f32))
                .rasterize(ScaleFactor::ONE);
            assert_eq!(img.width, sz);
        }
    }

    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "kit-cov",
            LogicalSize::new(px(500.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let activations = Rc::new(Cell::new(0u32));
    let act_cb = Rc::clone(&activations);
    let theme = Theme::dark();

    let (btn_node, ov_nodes) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        assert_eq!(ctx.theme().palette.canvas, theme.palette.canvas);
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());

        let img_data = Arc::new(DecodedImage::from_premul_rgba8(
            2,
            2,
            Bytes::from(vec![255u8; 16]),
        ));
        let img_node = ctx.mount_image(
            root,
            ImageContent::new(ResourceId(1), img_data),
            LayoutStyle::default().size(px(16.0), px(16.0)),
            px(4.0),
        );
        ctx.animate_fill(img_node, Color::BLACK, Color::WHITE, 0.1);
        ctx.animate_pulse_opacity(img_node, 0.4, 1.0, 0.5);
        ctx.animate_infinite_spin(img_node);
        ctx.animate_spring_scalar(img_node, PropertyKind::ScaleX, 0.9, 1.0);

        let dead = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        ctx.window.remove_node(dead);
        ctx.set_a11y(dead, accesskit::Role::GenericContainer, "dead", None);
        ctx.set_focusable(dead, ui_core::tree::FocusPolicy::TabStop);
        ctx.set_z_index(dead, 1);

        Icon::new(IconName::Info).mount(&mut ctx, root);

        let gp_default = GlassPanel::default()
            .padded(LogicalEdges::all(px(6.0)))
            .clip_rounded(false)
            .mount(&mut ctx, root);
        PanelHeader::new("Header Only").mount(&mut ctx, gp_default);
        PanelHeader::new("Header Sub")
            .subtitle("sub")
            .mount(&mut ctx, gp_default);
        let _ = GlassOverlay::default().mount(&mut ctx, root);
        let _ = ContentBox::default().mount(&mut ctx, root);

        let sep_h = Separator::horizontal().margin(px(2.0));
        assert_eq!(sep_h.orientation, SeparatorOrientation::Horizontal);
        sep_h.mount(&mut ctx, root);
        let sep_v = Separator::vertical().margin(px(2.0));
        assert_eq!(sep_v.orientation, SeparatorOrientation::Vertical);
        sep_v.mount(&mut ctx, root);

        EmptyState::new("Empty")
            .description("Desc")
            .icon(None)
            .mount(&mut ctx, root);
        EmptyState::new("Empty With Icon").mount(&mut ctx, root);
        Skeleton::new(px(80.0), px(12.0))
            .animated(true)
            .mount(&mut ctx, root);
        Skeleton::new(px(80.0), px(12.0))
            .animated(false)
            .mount(&mut ctx, root);

        let btn = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_focusable(btn, ui_core::tree::FocusPolicy::TabStop);
        attach_button_motion(&mut ctx, btn, Color::TRANSPARENT, None, false, false);
        attach_button_motion(&mut ctx, btn, theme.palette.control, None, false, false);
        attach_button_motion(&mut ctx, btn, theme.palette.accent, None, false, false);
        attach_button_motion(&mut ctx, btn, theme.palette.content, None, false, false);
        attach_button_motion(&mut ctx, btn, Color::TRANSPARENT, None, false, true);
        attach_row_motion(&mut ctx, btn, Color::TRANSPARENT, true);
        attach_row_motion(&mut ctx, btn, theme.palette.content, false);
        attach_input_motion(
            &mut ctx,
            btn,
            theme.palette.content,
            theme.palette.danger,
            true,
            false,
        );
        attach_input_motion(
            &mut ctx,
            btn,
            theme.palette.content,
            theme.palette.content_border,
            false,
            true,
        );
        attach_swatch_motion(&mut ctx, btn, true);
        wire_click_handler(&mut ctx, btn, true, || {});
        wire_click_handler(&mut ctx, btn, false, move || {
            act_cb.set(act_cb.get() + 1);
        });

        let mut ovs = Vec::new();
        for dir in [
            OverlayDirection::Center,
            OverlayDirection::FromTop,
            OverlayDirection::FromBottom,
            OverlayDirection::FromLeft,
            OverlayDirection::FromRight,
        ] {
            let n = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(40.0), px(20.0)),
                VisualStyle::default(),
            );
            OverlayTransition::animate_enter(&mut ctx, n, dir);
            ovs.push((n, dir));
        }
        (btn, ovs)
    };

    app.step_window(win, 16.0).expect("step");
    {
        let w = app.window_mut(win).expect("win");
        w.interaction.focus.focus(&w.tree, btn_node, true);
    }
    app.key_tap(win, KeyCode::Enter, Modifiers::empty());
    app.key_tap(win, KeyCode::Space, Modifiers::empty());
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    assert_eq!(activations.get(), 2);

    let reduced = Theme::from_config(ThemeConfig {
        reduce_motion: true,
        ..ThemeConfig::default()
    });
    {
        let w = app.window_mut(win).expect("win");
        for (n, dir) in &ov_nodes {
            OverlayTransition::animate_exit_and_remove(w, *n, &theme, *dir);
        }
        let dead = ov_nodes[0].0;
        w.remove_node(dead);
        OverlayTransition::animate_exit_and_remove(w, dead, &theme, OverlayDirection::Center);
        OverlayTransition::animate_scrim_exit_and_remove(
            w,
            dead,
            None,
            &theme,
            OverlayDirection::Center,
        );

        let root = w.tree.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let s1 = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        let p1 = ctx.mount_box(s1, LayoutStyle::default(), VisualStyle::default());
        let s2 = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        let s3 = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        let s4 = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        let p4 = ctx.mount_box(s4, LayoutStyle::default(), VisualStyle::default());

        OverlayTransition::animate_scrim_exit_and_remove(
            ctx.window,
            s1,
            Some(p1),
            &theme,
            OverlayDirection::FromLeft,
        );
        OverlayTransition::animate_scrim_exit_and_remove(
            ctx.window,
            s2,
            None,
            &theme,
            OverlayDirection::FromRight,
        );
        OverlayTransition::animate_scrim_exit_and_remove(
            ctx.window,
            s3,
            None,
            &reduced,
            OverlayDirection::Center,
        );
        ctx.window.timeline.set_reduce_motion(true);
        OverlayTransition::animate_exit_and_remove(
            ctx.window,
            p4,
            &theme,
            OverlayDirection::FromTop,
        );
        OverlayTransition::animate_scrim_exit_and_remove(
            ctx.window,
            s4,
            Some(p4),
            &theme,
            OverlayDirection::FromTop,
        );
    }
    app.step_window(win, 200.0).expect("exit done");
}

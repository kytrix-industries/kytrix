use std::{cell::Cell, rc::Rc, sync::Arc};

use bytes::Bytes;
use ui::{
    color::Color,
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price, format_signed_delta},
        icon::{Icon, IconName},
        interactive::{
            OverlayDirection, OverlayTransition, attach_button_motion, attach_input_motion,
            attach_row_motion, wire_click_handler,
        },
        surface::{
            CanvasRoot, ContentBox, EmptyState, GlassOverlay, GlassPanel, Separator, StatusBeacon,
        },
    },
    math::{LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    resources::{DecodedImage, ImageContent, ResourceId},
    style::{LayoutStyle, VisualStyle},
    theme::{
        ControlSize, Density, DensityMetrics, MarketColorScheme, SurfaceRole, TextRole, Theme,
        ThemeConfig, ThemeSignal, blend_over, relative_luminance, wcag_contrast_ratio,
    },
};

#[test]
fn theme_contrast_tokens_and_signal_full_coverage() {
    assert_eq!(
        blend_over(Color::TRANSPARENT, Color::TRANSPARENT),
        Color::TRANSPARENT
    );
    assert_eq!(relative_luminance(Color::TRANSPARENT), 0.0);
    let semi = Color::srgb(1.0, 1.0, 1.0, 0.5);
    let blended = blend_over(semi, Color::BLACK);
    assert!(blended.alpha() > 0.99);

    let cr_trans = wcag_contrast_ratio(semi, Color::BLACK);
    let cr_dark_on_light = wcag_contrast_ratio(Color::BLACK, Color::WHITE);
    let cr_light_on_dark = wcag_contrast_ratio(Color::WHITE, Color::BLACK);
    assert!(cr_trans > 1.0);
    assert!((cr_dark_on_light - cr_light_on_dark).abs() < 0.01);

    let theme = Theme::dark();
    for role in [
        SurfaceRole::Canvas,
        SurfaceRole::GlassPanel,
        SurfaceRole::GlassOverlay,
        SurfaceRole::Content,
        SurfaceRole::Control,
        SurfaceRole::FlatRow,
    ] {
        let vis = theme.surface_visual(role);
        assert!(vis.backdrop_blur.value() >= 0.0);
    }
    assert_ne!(theme.market_color(true), theme.market_color(false));
    assert_eq!(theme.series_color(0), theme.series_color(6));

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
    assert_eq!(format_compact_volume(999_999.999).as_str(), "1.00M");
    assert!(format_price(1e39, 2).len() > 30);
    assert!(format_price(1e39, 0).len() > 30);
}

#[test]
fn kit_context_icons_surfaces_and_interactive_full_coverage() {
    for sz in 10u32..42u32 {
        for &name in IconName::ALL {
            let img = Icon::new(name)
                .size(px(sz as f32))
                .rasterize(ScaleFactor::ONE);
            assert_eq!(img.width, sz);
        }
    }

    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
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

        let dead = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        ctx.window.remove_node(dead);
        ctx.set_a11y(dead, accesskit::Role::GenericContainer, "dead", None);
        ctx.set_focusable(dead, ui::tree::FocusPolicy::TabStop);
        ctx.set_z_index(dead, 1);

        Icon::new(IconName::Info).mount(&mut ctx, root);
        Icon::new(IconName::Restore).update_node(ctx.window, dead, theme.palette.text_primary);
        StatusBeacon::new(theme.palette.market_up).mount(&mut ctx, root);
        StatusBeacon::new(theme.palette.market_up)
            .glow_scale(1.0)
            .mount(&mut ctx, root);

        let tmp_parent = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        let tmp_txt = ctx.mount_text(
            tmp_parent,
            "a",
            TextRole::Label,
            theme.palette.text_primary,
            LayoutStyle::default(),
        );
        ctx.set_text(tmp_txt, "b");
        ctx.set_visual_style(
            tmp_parent,
            VisualStyle::default().with_background(Color::BLACK),
        );
        ctx.set_a11y_hidden(tmp_parent, true);
        ctx.clear_children(tmp_parent);
        ctx.remove_node(tmp_parent);

        let _ = GlassPanel::default().mount(&mut ctx, root);
        let _ = GlassOverlay::default().mount(&mut ctx, root);
        let _ = ContentBox::default().mount(&mut ctx, root);

        let sep_h = Separator::horizontal().margin(px(2.0));
        assert!(sep_h.horizontal);
        sep_h.mount(&mut ctx, root);
        let sep_v = Separator::vertical().margin(px(2.0));
        assert!(!sep_v.horizontal);
        sep_v.mount(&mut ctx, root);

        EmptyState::new("Empty")
            .description("Desc")
            .icon(None)
            .mount(&mut ctx, root);
        EmptyState::new("Empty With Icon").mount(&mut ctx, root);

        let btn = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default().with_background(Color::TRANSPARENT),
        );
        ctx.set_focusable(btn, ui::tree::FocusPolicy::TabStop);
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
        w.focus_node(btn_node, true);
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

        let root = w.root();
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
        ctx.window.set_reduce_motion(true);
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

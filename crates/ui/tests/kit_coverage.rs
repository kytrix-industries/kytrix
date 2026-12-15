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

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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

        let img_data = Arc::new(DecodedImage::from_linear_premul_srgba8(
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
        attach_button_motion(&mut ctx, btn, Color::TRANSPARENT, None, false);
        attach_button_motion(&mut ctx, btn, theme.palette.control, None, false);
        attach_button_motion(&mut ctx, btn, theme.palette.accent, None, false);
        attach_button_motion(&mut ctx, btn, theme.palette.content, None, false);
        attach_button_motion(&mut ctx, btn, Color::TRANSPARENT, None, true);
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

#[test]
fn ui_remaining_public_api_full_coverage() {
    use std::{cell::RefCell, rc::Rc};

    use smol_str::SmolStr;
    use ui::{
        animation::{
            AnimationTimeline, Easing, MotionTable, NodeMotionSnapshot, PropertyKind, RepeatMode,
            SpringConfig, TransitionCurve,
        },
        chart::{
            ActiveBarGlow, ActiveBarGlowShape, BarInstance, BarStyle, ChartContent,
            TessellatedChart,
        },
        color::{Color, srgb_f32_to_linear},
        controls::button::{
            ButtonTone, IconButton, IconButtonStyle, IconTintColors, SegmentedControl,
            SegmentedOption,
        },
        event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
        headless::{HeadlessApp, HeadlessBackend},
        kit::{context::UiContext, icon::IconName, surface::StatusBeacon},
        math::{Affine2D, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
        style::{Cursor, InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
        text::shaper::TextSpan,
        theme::Theme,
        tooltip::{TooltipContent, TooltipSource, TooltipStyle},
        tree::ScrollAxes,
    };

    assert!((srgb_f32_to_linear(f32::from_bits(1.0f32.to_bits() - 1)) - 1.0).abs() < 1e-5);

    let sc_bad = SpringConfig::critical(0.0, -1.0);
    assert!(sc_bad.stiffness > 0.0 && sc_bad.mass > 0.0);
    assert!(NodeMotionSnapshot::IDENTITY.is_effective_identity());
    assert!(
        NodeMotionSnapshot {
            opacity: Some(1.0),
            ..NodeMotionSnapshot::IDENTITY
        }
        .is_effective_identity()
    );
    for snap in [
        NodeMotionSnapshot {
            translate: Vec2::new(1.0, 0.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            translate: Vec2::new(0.0, 1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            scale: Vec2::new(2.0, 1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            scale: Vec2::new(1.0, 2.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            rotate_rad: 0.2,
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            opacity: Some(0.5),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            fill: Some(Color::WHITE),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            border_color: Some(Color::WHITE),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            rect_x: Some(1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            rect_y: Some(1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            rect_w: Some(1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        NodeMotionSnapshot {
            rect_h: Some(1.0),
            ..NodeMotionSnapshot::IDENTITY
        },
    ] {
        assert!(!snap.is_effective_identity());
    }

    let c1 = TooltipContent::from(SmolStr::new_static("a"));
    let c2 = TooltipContent::from("b");
    let c3 = TooltipContent::from(String::from("c"));
    assert_eq!(c1.text.as_str(), "a");
    assert_eq!(c2.text.as_str(), "b");
    assert_eq!(c3.text.as_str(), "c");
    let src_s = TooltipSource::Static(c1);
    let src_d = TooltipSource::Dynamic(Rc::new(|| None));
    assert!(format!("{src_s:?}").contains("Static"));
    assert_eq!(format!("{src_d:?}"), "Dynamic(..)");
    assert!(src_d.static_text().is_none());

    let theme = Theme::dark();
    let _muted = IconTintColors::muted(&theme);
    let _danger = IconTintColors::danger(&theme);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "api-cov",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let mut tl = AnimationTimeline::new();
    let dummy_node = app.window(win).unwrap().root();
    tl.start_scalar(
        Some(dummy_node),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        TransitionCurve::Timed {
            duration_s: 1.0,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(tl.set_scalar(dummy_node, PropertyKind::TranslateX, 5.0));
    assert!(!tl.set_scalar(dummy_node, PropertyKind::TranslateX, 5.0));

    let mut mt = MotionTable::new();
    let (o1, _, l1) = mt.bind_node_full(
        dummy_node,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        true,
    );
    let (o2, _, l2) = mt.bind_node_full(
        dummy_node,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        true,
    );
    assert_eq!((o1, l1), (o2, l2));
    assert_eq!(mt.logical_affine(0, 0.0), Affine2D::IDENTITY);

    let mut chart_content = ChartContent::new();
    chart_content.push_bars(vec![
        BarInstance {
            style: BarStyle::Hollow,
            x_center: 10.0,
            body_width: 8.0,
            open_y: 20.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 10.0,
            wick_bottom: 30.0,
            stroke_width: 1.0,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Hollow,
            x_center: 24.0,
            body_width: 8.0,
            open_y: 12.0,
            close_y: 24.0,
            wick_width: 1.0,
            wick_top: 12.0,
            wick_bottom: 24.0,
            stroke_width: 1.0,
            body_color: Color::TRANSPARENT,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Ohlc,
            x_center: 38.0,
            body_width: 8.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 1.0,
            wick_top: 5.0,
            wick_bottom: 25.0,
            stroke_width: 1.0,
            body_color: Color::TRANSPARENT,
            wick_color: Color::TRANSPARENT,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Ohlc,
            x_center: 52.0,
            body_width: 8.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 1.0,
            wick_top: 5.0,
            wick_bottom: 25.0,
            stroke_width: 1.0,
            body_color: Color::TRANSPARENT,
            wick_color: Color::WHITE,
            glow: None,
        },
    ]);
    chart_content.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
        },
        color: Color::TRANSPARENT,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    chart_content.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.0,
        outer_alpha: 0.0,
    });
    chart_content.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    chart_content.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::HollowCandle {
            x_center: 20.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
            stroke_width: 1.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    chart_content.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(30.0), px(30.0)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: None,
            seg2_start: None,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    chart_content.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(f32::MAX), px(f32::MAX)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: None,
            seg2_start: None,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    let mut tess = TessellatedChart::default();
    tess.build_from_content(&chart_content, LogicalPoint::ZERO, ScaleFactor::ONE);
    assert!(!tess.is_empty());

    let custom_clicks = Rc::new(Cell::new(0usize));
    let (custom_btn, tip_a, tip_b, tip_dyn_state, dyn_node, sc_both, sc_h_inner, dead_id) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let dead = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.remove_node(dead);

        let beacon = StatusBeacon::new(Color::hex(0x22C55E));
        let bn = {
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let b = beacon.mount(&mut ctx, root);
            ctx.set_tooltip_content(b, TooltipContent::plain("beacon"));
            b
        };
        beacon.update_node(w, &theme, bn);
        beacon.update_node(w, &theme, dead);

        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let surf_nodes = IconButton::new(IconName::Search, "S")
            .style(IconButtonStyle::Surface)
            .cursor(Cursor::Grab)
            .icon_color(Color::WHITE)
            .tooltip("search")
            .mount_with_nodes(&mut ctx, root, || {});
        IconButton::new(IconName::Search, "S2")
            .style(IconButtonStyle::Surface)
            .disabled(true)
            .apply_in_place(ctx.window, &theme, surf_nodes);
        IconButton::new(IconName::Search, "S3")
            .style(IconButtonStyle::Surface)
            .disabled(false)
            .apply_in_place(ctx.window, &theme, surf_nodes);
        let _ = ctx
            .window
            .set_layout_style(surf_nodes.button, LayoutStyle::default().display_none());
        IconButton::new(IconName::Search, "S4")
            .style(IconButtonStyle::Surface)
            .apply_in_place(ctx.window, &theme, surf_nodes);
        let _tint_active = IconButton::new(IconName::Search, "Act")
            .style(IconButtonStyle::TintOnly)
            .active(true)
            .mount_with_nodes(&mut ctx, root, || {});
        let tint_danger = IconButton::new(IconName::Close, "D")
            .style(IconButtonStyle::TintOnly)
            .tone(ButtonTone::Danger)
            .disabled(true)
            .mount_with_nodes(&mut ctx, root, || {});
        IconButton::new(IconName::Close, "D2")
            .style(IconButtonStyle::TintOnly)
            .icon_color(Color::WHITE)
            .disabled(true)
            .apply_in_place(ctx.window, &theme, tint_danger);
        IconButton::new(IconName::Close, "D3")
            .style(IconButtonStyle::TintOnly)
            .tint_colors(IconTintColors::muted(&theme))
            .disabled(false)
            .apply_in_place(ctx.window, &theme, tint_danger);
        IconButton::new(IconName::Close, "D4")
            .style(IconButtonStyle::TintOnly)
            .apply_in_place(
                ctx.window,
                &theme,
                ui::controls::button::IconButtonNodes {
                    button: dead,
                    icon: dead,
                },
            );

        let mut icon_seg = SegmentedControl::new(
            vec![
                SegmentedOption::icon("i0", IconName::Search, "I0"),
                SegmentedOption::icon("i1", IconName::Settings, "I1"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let icon_child = ctx.window.first_child(icon_seg.buttons()[1]).unwrap();
        ctx.window.remove_node(icon_child);
        assert!(icon_seg.set_selected(ctx.window, 1, &theme));

        let _ = SegmentedControl::new(
            vec![
                SegmentedOption::new("p0", "P0"),
                SegmentedOption::new("p1", "P1"),
            ],
            0,
        )
        .mount_custom(&mut ctx, root, |c, btn, _, _| {
            c.mount_box(
                btn,
                LayoutStyle::default().size(px(8.0), px(8.0)),
                VisualStyle::default(),
            )
        });
        let cc = Rc::clone(&custom_clicks);
        let (custom_h, _) = SegmentedControl::new(
            vec![
                SegmentedOption::new("c0", "C0"),
                SegmentedOption::new("c1", "C1"),
            ],
            0,
        )
        .mount_custom_with(
            &mut ctx,
            root,
            |c, btn, _, _| {
                c.mount_box(
                    btn,
                    LayoutStyle::default().size(px(8.0), px(8.0)),
                    VisualStyle::default(),
                )
            },
            move |_| cc.set(cc.get() + 1),
        );
        let custom_btn = custom_h.buttons()[1];
        drop(ctx);

        let p_solo = w
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let c_solo = w
            .create_box(p_solo, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        assert!(w.reorder_child(dead, c_solo, 0).is_err());
        assert!(w.reorder_child(p_solo, dead, 0).is_err());
        assert!(w.reorder_child(root, c_solo, 0).is_err());
        assert!(!w.reorder_child(p_solo, c_solo, 0).unwrap());

        let tip_a = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(200.0))
                    .size(px(50.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let tip_b = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(70.0), px(200.0))
                    .size(px(50.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let tip_disabled = w
            .create_box(
                tip_a,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = w.set_inherited_patch(
            tip_disabled,
            InheritedPatch {
                enabled: InheritValue::Value(false),
                ..Default::default()
            },
        );
        w.set_tooltip(tip_a, Some(SmolStr::new_static("TipA")));
        w.set_tooltip(tip_b, Some(SmolStr::new_static("TipB")));
        w.clear_tooltip(dead);
        w.clear_tooltip(p_solo);
        assert!(w.resolve_tooltip(tip_a).is_some());
        assert!(w.resolve_tooltip(p_solo).is_none());
        w.set_tooltip_content(dead, Some(TooltipContent::plain("x")));
        w.set_dynamic_tooltip(dead, || None);

        let dyn_state: Rc<RefCell<Option<TooltipContent>>> =
            Rc::new(RefCell::new(Some(TooltipContent::plain("Dyn1"))));
        let dyn_node = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(140.0), px(200.0))
                    .size(px(50.0), px(30.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let ds = Rc::clone(&dyn_state);
        w.set_dynamic_tooltip(dyn_node, move || ds.borrow().clone());

        let sc_both = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(210.0), px(100.0))
                    .size(px(60.0), px(60.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(sc_both, ScrollAxes::Both);
        let _ = w
            .create_box(
                sc_both,
                LayoutStyle::default().size(px(300.0), px(300.0)),
                VisualStyle::default(),
            )
            .unwrap();

        let sc_h_outer = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(290.0), px(100.0))
                    .size(px(80.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(sc_h_outer, ScrollAxes::Horizontal);
        let sc_h_inner = w
            .create_box(
                sc_h_outer,
                LayoutStyle::default().size(px(200.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();
        w.enable_scroll(sc_h_inner, ScrollAxes::Horizontal);
        let _ = w
            .create_box(
                sc_h_inner,
                LayoutStyle::default().size(px(400.0), px(40.0)),
                VisualStyle::default(),
            )
            .unwrap();

        let mut glow_only = ChartContent::new();
        glow_only.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(10.0), px(10.0)),
                tip_radius: 2.0,
                stroke_width: 1.0,
                seg1_start: None,
                seg2_start: None,
            },
            color: Color::WHITE,
            inner_sigma: 2.0,
            outer_sigma: 6.0,
            inner_alpha: 0.5,
            outer_alpha: 0.3,
        });
        w.set_state_style(
            tip_a,
            ui::style::NodeStateStyle::default().with_hover(ui::style::StateStyleTarget {
                fill: Some(Color::WHITE),
                ..Default::default()
            }),
        );
        let _ = w.create_chart(
            root,
            ui::tree::ChartNodeId(9090),
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
            glow_only,
        );

        (
            custom_btn, tip_a, tip_b, dyn_state, dyn_node, sc_both, sc_h_inner, dead,
        )
    };

    app.step_window(win, 16.0).unwrap();

    let cb_rect = app.window(win).unwrap().node_rect(custom_btn).unwrap();
    app.click(
        win,
        cb_rect.origin.x.0 + cb_rect.size.width.0 * 0.5,
        cb_rect.origin.y.0 + cb_rect.size.height.0 * 0.5,
    );
    assert_eq!(custom_clicks.get(), 1);

    let w_ref = app.window(win).unwrap();
    assert!(w_ref.active_tooltip_label().is_none());

    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(230.0), px(120.0)),
            delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::SHIFT,
        },
    );
    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(230.0), px(120.0)),
            delta: ScrollDelta::Pages { x: 0.0, y: 0.5 },
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(230.0), px(120.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(f32::NAN), px(f32::NAN))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(310.0), px(120.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(500.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = (sc_both, sc_h_inner);

    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(15.0), px(205.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 16.0).unwrap();
    app.window_mut(win)
        .unwrap()
        .set_state_style(tip_a, ui::style::NodeStateStyle::default());
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(90.0), px(215.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.window_mut(win).unwrap().clear_tooltip(tip_b);
    app.window_mut(win)
        .unwrap()
        .set_tooltip(tip_b, Some(SmolStr::new_static("TipB2")));
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(160.0), px(215.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 500.0).unwrap();
    assert!(app.window(win).unwrap().active_tooltip().is_some());
    assert!(app.window(win).unwrap().active_tooltip_label().is_some());

    {
        let w = app.window_mut(win).unwrap();
        let style = TooltipStyle {
            font_size: px(12.0),
            ..Default::default()
        };
        w.set_tooltip_style(style);
        *tip_dyn_state.borrow_mut() = Some(TooltipContent::plain("Dyn1"));
        w.refresh_active_tooltip();
        *tip_dyn_state.borrow_mut() = Some(TooltipContent::rich(
            "Dyn1",
            vec![TextSpan {
                start: 0,
                end: 4,
                color: Some(Color::WHITE),
                font_weight: Some(700),
                font_slant: None,
                underline: None,
            }],
        ));
        w.refresh_active_tooltip();
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(162.0), px(215.0)),
            modifiers: Modifiers::empty(),
        });
        *tip_dyn_state.borrow_mut() = None;
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(164.0), px(215.0)),
            modifiers: Modifiers::empty(),
        });
        assert!(w.active_tooltip().is_none());
    }

    {
        let w = app.window_mut(win).unwrap();
        *tip_dyn_state.borrow_mut() = Some(TooltipContent::plain("DynWarm"));
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(90.0), px(215.0)),
            modifiers: Modifiers::empty(),
        });
    }
    app.step_window(win, 500.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        assert!(w.active_tooltip().is_some());
        w.clear_tooltip(tip_b);
        assert!(w.active_tooltip().is_none());
        *tip_dyn_state.borrow_mut() = None;
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(160.0), px(215.0)),
            modifiers: Modifiers::empty(),
        });
        assert!(w.active_tooltip().is_none());
        *tip_dyn_state.borrow_mut() = Some(TooltipContent::plain("DynAgain"));
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(162.0), px(215.0)),
            modifiers: Modifiers::empty(),
        });
    }
    app.step_window(win, 500.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        assert!(w.active_tooltip().is_some());
        let _ = w.set_layout_style(dyn_node, LayoutStyle::default().display_none());
        w.refresh_active_tooltip();
        assert!(w.active_tooltip().is_none());

        let _ = w.set_layout_style(
            dyn_node,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(140.0), px(200.0))
                .size(px(50.0), px(30.0)),
        );
        for _ in 0..20 {
            let _ = w.create_box(dyn_node, LayoutStyle::default(), VisualStyle::default());
        }
    }
    app.step_window(win, 600.0).unwrap();
    {
        let w = app.window_mut(win).unwrap();
        w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(160.0), px(215.0)),
            modifiers: Modifiers::empty(),
        });
        w.remove_node(dyn_node);
        assert!(w.active_tooltip().is_none());
        w.capture_pointer_with_cursor(dead_id, Cursor::Grab);
        w.capture_pointer_with_cursor(tip_a, Cursor::Grab);
        w.release_pointer(tip_a);
        w.handle_input(&InputKind::PointerDown {
            position: LogicalPoint::new(px(20.0), px(215.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        w.capture_pointer_with_cursor(tip_a, Cursor::Grabbing);
        w.release_pointer(tip_a);
    }
}

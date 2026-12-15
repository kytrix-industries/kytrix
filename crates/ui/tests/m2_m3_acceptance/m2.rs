use std::sync::Arc;

use accesskit::{NodeId as A11yNodeId, TreeId};
use accesskit_consumer::Tree as A11yTree;
use ui::{
    color::Color,
    controls::{
        feedback::{Badge, BadgeTone},
        input::{SecretInput, TextInput},
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton},
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{
        FontFamilyRole, LayoutStyle, NodeStateStyle, ShadowStyle, StateStyleTarget, VisualStyle,
    },
    text::shaper::TextStyle,
    theme::{
        ChromeHeights, CircadianPreset, CircadianTokens, ControlGeometryTokens, ControlSize,
        IconSize, MarketColorScheme, RadiusTokens, SpacingTokens, SurfaceRole, TextRole, Theme,
        ThemeConfig, blend_over, wcag_contrast_ratio,
    },
};

#[test]
fn m2_surfaces_circadian_and_decoupled_palettes() {
    let intl = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: false,
    });
    let asia = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::Asia,
        reduce_motion: false,
    });

    assert_eq!(intl.palette.success, asia.palette.success);
    assert_eq!(intl.palette.warning, asia.palette.warning);
    assert_eq!(intl.palette.danger, asia.palette.danger);
    assert_eq!(intl.palette.info, asia.palette.info);
    assert_ne!(intl.palette.market_up, asia.palette.market_up);
    assert_ne!(intl.palette.market_down, asia.palette.market_down);
    assert_eq!(intl.market_color(true), intl.palette.market_up);
    assert_eq!(intl.market_color(false), intl.palette.market_down);
    assert_eq!(asia.market_color(true), asia.palette.market_up);
    assert_eq!(asia.market_color(false), asia.palette.market_down);

    for role in [
        SurfaceRole::Canvas,
        SurfaceRole::ShellBar,
        SurfaceRole::GlassPanel,
        SurfaceRole::SectionCard,
        SurfaceRole::InputWell,
        SurfaceRole::Control,
        SurfaceRole::FlatRow,
    ] {
        let vis = intl.surface_visual(role);
        match role {
            SurfaceRole::Canvas => {
                assert!(vis.gradient.is_some());
                assert_eq!(vis.background, intl.palette.canvas);
            }
            SurfaceRole::ShellBar => {
                assert_eq!(vis.backdrop_blur.value(), 16.0);
                assert_eq!(vis.corner_radius.top_left, px(0.0));
            }
            SurfaceRole::GlassPanel => {
                assert_eq!(vis.backdrop_blur.value(), 20.0);
                assert_eq!(vis.corner_radius.top_left, intl.radius.md);
            }
            SurfaceRole::SectionCard => {
                assert_eq!(vis.backdrop_blur.value(), 0.0);
                assert_eq!(vis.background, intl.palette.section_card);
                assert_eq!(vis.corner_radius.top_left, intl.radius.md);
            }
            SurfaceRole::InputWell => {
                assert_eq!(vis.background, intl.palette.input_well);
                assert_eq!(vis.corner_radius.top_left, intl.radius.sm);
            }
            SurfaceRole::Control => {
                assert_eq!(vis.background, intl.palette.control);
                assert_eq!(vis.corner_radius.top_left, intl.radius.sm);
            }
            SurfaceRole::FlatRow => {
                assert_eq!(vis.background, Color::TRANSPARENT);
                assert_eq!(vis.corner_radius.top_left, intl.radius.sm);
            }
        }
    }

    assert_eq!(intl.palette.follow_groups.len(), 9);
    for g in intl.palette.follow_groups {
        let eff_bg = blend_over(g.background, intl.palette.canvas);
        assert!(wcag_contrast_ratio(g.foreground, eff_bg) >= 4.5);
        assert!(g.dot.alpha() > 0.5 && g.border.alpha() > 0.05);
    }
    assert_eq!(intl.palette.chart_series.len(), 6);
    assert_eq!(intl.series_color(0), intl.palette.chart_series[0]);
    assert_eq!(intl.series_color(6), intl.palette.chart_series[0]);
    assert_eq!(intl.palette.sentiment_scale.len(), 5);
    assert_eq!(intl.palette.severity_scale.len(), 4);
    assert_eq!(
        intl.palette.map_palette.vessel_highlight_base,
        intl.palette.info
    );

    let tokens = CircadianTokens::default();
    let p_day: CircadianPreset = tokens.day;
    let p_eve: CircadianPreset = tokens.evening;
    let p_night: CircadianPreset = tokens.night;
    assert_ne!(p_day.spot_color, p_eve.spot_color);
    assert_ne!(p_eve.spot_color, p_night.spot_color);

    let bd_night = intl.circadian_backdrop(3.0 * 60.0);
    let bd_day = intl.circadian_backdrop(12.0 * 60.0);
    let bd_eve = intl.circadian_backdrop(21.0 * 60.0);
    let bd_blend_nd = intl.circadian_backdrop(9.0 * 60.0);
    let bd_blend_de = intl.circadian_backdrop(18.0 * 60.0);
    let bd_blend_en_pre = intl.circadian_backdrop(23.0 * 60.0 + 50.0);
    let bd_blend_en_post = intl.circadian_backdrop(5.0);
    let bd_nan = intl.circadian_backdrop(f32::NAN);

    assert_eq!(bd_night.spotlight.color, p_night.spot_color);
    assert_eq!(bd_day.spotlight.color, p_day.spot_color);
    assert_eq!(bd_eve.spotlight.color, p_eve.spot_color);
    assert_ne!(bd_blend_nd.spotlight.color, p_night.spot_color);
    assert_ne!(bd_blend_nd.spotlight.color, p_day.spot_color);
    assert_ne!(bd_blend_de.spotlight.color, p_day.spot_color);
    assert_ne!(bd_blend_de.spotlight.color, p_eve.spot_color);
    assert_ne!(bd_blend_en_pre.spotlight.color, p_eve.spot_color);
    assert_ne!(bd_blend_en_post.spotlight.color, p_night.spot_color);
    assert_eq!(
        bd_nan.spotlight.color,
        intl.circadian_backdrop(0.0).spotlight.color
    );
    assert_eq!(bd_day.base, intl.palette.canvas);
    assert!(bd_day.frost.top_height > px(0.0));
}

#[test]
fn m2_typography_all_11_roles_and_masked_text_editor() {
    let theme = Theme::dark();
    let expected = [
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
    ];
    for (role, sz, weight, lh, fam, tab) in expected {
        let ts = theme.text_style(role, theme.palette.text_primary);
        assert_eq!(ts.font_size, px(sz), "{role:?}");
        assert_eq!(ts.font_weight, weight, "{role:?}");
        assert!((ts.line_height - lh).abs() < 1e-4, "{role:?}");
        assert_eq!(ts.family_role, fam, "{role:?}");
        assert_eq!(ts.tabular_nums, tab, "{role:?}");
    }

    let plain_tab = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .tabular();
    assert!(plain_tab.tabular_nums);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "m2-type-mask",
            LogicalSize::new(px(640.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let (plain, secret) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let col = ctx.mount_box(
            root,
            LayoutStyle::default()
                .column()
                .gap(px(0.0), px(8.0))
                .padding(LogicalEdges::all(px(16.0))),
            VisualStyle::default(),
        );
        let p_in = TextInput::new("public-ok").mount(&mut ctx, col);
        let s_in = SecretInput::new("top-secret-42").mount(&mut ctx, col);
        (p_in, s_in)
    };
    app.step_window(win, 16.0).unwrap();
    app.activate_a11y(win);
    let a11y_tree = A11yTree::new(app.take_a11y_update(win).expect("initial a11y tree"), true);
    let sec_a11y_val = a11y_tree
        .state()
        .node_by_tree_local_id(A11yNodeId(secret.text_node().to_bits() + 1), TreeId::ROOT)
        .and_then(|n| n.value());
    assert!(
        sec_a11y_val
            .as_deref()
            .is_some_and(|v| !v.contains("top-secret")),
        "masked a11y value must not expose plaintext: {sec_a11y_val:?}"
    );

    let disp = {
        let w = app.window(win).unwrap();
        let ed = w.editor(secret.text_node()).unwrap();
        let (disp, _) = ed.display_text_and_spans();
        assert_ne!(ed.buffer_byte_to_display_byte(4), 4);
        assert_eq!(
            ed.display_byte_to_buffer_byte(ed.buffer_byte_to_display_byte(4)),
            4
        );
        disp
    };
    assert!(!disp.contains("top-secret"));
    assert_eq!(disp.chars().count(), "top-secret-42".chars().count());

    let cmd = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    {
        let w = app.window_mut(win).unwrap();
        plain.focus(w);
    }
    app.key_tap(win, KeyCode::KeyA, cmd);
    app.key_tap(win, KeyCode::KeyC, cmd);
    {
        let w = app.window_mut(win).unwrap();
        secret.focus(w);
    }
    app.key_tap(win, KeyCode::KeyA, cmd);
    app.key_tap(win, KeyCode::KeyC, cmd);
    app.key_tap(win, KeyCode::KeyX, cmd);
    assert_eq!(secret.value(app.window(win).unwrap()), "top-secret-42");

    {
        let w = app.window_mut(win).unwrap();
        plain.focus(w);
        w.clear_editor(plain.text_node(), true);
    }
    app.key_tap(win, KeyCode::KeyV, cmd);
    assert_eq!(plain.value(app.window(win).unwrap()), "public-ok");

    let rect = app
        .window(win)
        .unwrap()
        .node_rect(secret.text_node())
        .unwrap();
    app.click(
        win,
        rect.origin.x.0 + 4.0,
        rect.origin.y.0 + rect.size.height.0 * 0.5,
    );
    app.step_window(win, 16.0).unwrap();
    let sel = app
        .window(win)
        .unwrap()
        .editor(secret.text_node())
        .unwrap()
        .selection;
    assert!(sel.is_collapsed());
}

#[test]
fn m2_4px_quantum_grid_multi_child_row_parity_and_shadow_damage() {
    let rad = RadiusTokens::default();
    let sp = SpacingTokens::default();
    let ch = ChromeHeights::default();
    let cg = ControlGeometryTokens::default();
    assert_eq!(rad.none, px(0.0));
    assert_eq!(rad.xs, px(2.0));
    assert_eq!(rad.sm, px(4.0));
    assert_eq!(rad.md, px(8.0));
    assert_eq!(rad.lg, px(12.0));
    assert!(rad.pill.0 >= 999.0);
    assert_eq!(sp.xs, px(4.0));
    assert_eq!(sp.sm, px(8.0));
    assert_eq!(sp.md, px(12.0));
    assert_eq!(sp.lg, px(16.0));
    assert_eq!(ch.control_xs, ControlSize::Xs.height());
    assert_eq!(ch.control_sm, ControlSize::Sm.height());
    assert_eq!(ch.control_md, ControlSize::Md.height());
    assert_eq!(cg.switch_width, px(32.0));
    assert_eq!(cg.switch_height, px(16.0));
    assert_eq!(IconSize::Xs.px(), px(12.0));
    assert_eq!(IconSize::Sm.px(), px(16.0));
    assert_eq!(IconSize::Md.px(), px(20.0));
    assert_eq!(IconSize::Lg.px(), px(24.0));

    let theme = Theme::dark();
    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "m2-parity",
                LogicalSize::new(px(480.0), px(200.0)),
                ScaleFactor::new(dpr),
            )
            .unwrap();
        let (row_node, dot_node, icon_node, badge_node) = {
            let w = app.window_mut(win).unwrap();
            let root = w.root();
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(6.0), px(0.0))
                    .height(px(28.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0))),
                VisualStyle::default(),
            );
            let mut dot_lay = LayoutStyle::default()
                .size(px(8.0), px(8.0))
                .flex_shrink(0.0);
            dot_lay.parity_align = true;
            let dot = ctx.mount_box(
                row,
                dot_lay,
                VisualStyle::default()
                    .with_background(theme.palette.accent)
                    .with_radius(theme.radius.pill),
            );
            let ic = Icon::new(IconName::Activity)
                .size(px(12.0))
                .color(theme.palette.text_primary)
                .mount(&mut ctx, row);
            ctx.mount_text(
                row,
                "MultiRow",
                TextRole::ControlLabel,
                theme.palette.text_primary,
                LayoutStyle::default(),
            );
            let b = Badge::new("LIVE")
                .tone(BadgeTone::Accent)
                .mount(&mut ctx, row);
            (row, dot, ic, b.root())
        };
        app.step_window(win, 16.0).unwrap();
        let w = app.window(win).unwrap();
        let gr = w.node_geometry(row_node).unwrap();
        for child in [dot_node, icon_node, badge_node] {
            let gc = w.node_geometry(child).unwrap();
            let top = gc.device_rect[1] - gr.device_rect[1];
            let bot = gr.device_rect[3] - gc.device_rect[3];
            assert!(
                (top - bot).abs() <= 1,
                "dpr={dpr}: multi-child row item vertically off-center top={top} bot={bot}"
            );
        }
    }

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "m2-shadow-dmg",
            LogicalSize::new(px(640.0), px(400.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let card = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let card = ctx.mount_box(
            root,
            LayoutStyle::default()
                .size(px(120.0), px(48.0))
                .inset_xy(px(40.0), px(40.0))
                .absolute(),
            VisualStyle::default()
                .with_background(theme.palette.control)
                .with_radius(theme.radius.sm),
        );
        let sh = ShadowStyle {
            offset: LogicalPoint::new(px(0.0), px(8.0)),
            blur: px(16.0),
            spread: px(0.0),
            color: Color::BLACK.with_opacity(0.6),
        };
        ctx.window.set_state_style(
            card,
            NodeStateStyle::default()
                .with_rest(StateStyleTarget::default().with_fill(theme.palette.control))
                .with_hover(
                    StateStyleTarget::default()
                        .with_fill(theme.palette.control_hover)
                        .with_shadow(sh),
                )
                .with_durations(0.0, 0.0),
        );
        card
    };
    app.step_window(win, 16.0).unwrap();
    let rect = app.window(win).unwrap().node_rect(card).unwrap();
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(
                px(rect.origin.x.0 + rect.size.width.0 * 0.5),
                px(rect.origin.y.0 + rect.size.height.0 * 0.5),
            ),
            modifiers: Modifiers::empty(),
        },
    );
    let out = app.step_window(win, 16.0).unwrap();
    let dmg = out.damage_rect.expect("shadow hover must emit damage rect");
    assert!(dmg[2] > rect.size.width.0 && dmg[3] > rect.size.height.0);
    assert!(dmg[2] * dmg[3] < 640.0 * 400.0 * 0.5);
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(2.0), px(2.0)),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
}

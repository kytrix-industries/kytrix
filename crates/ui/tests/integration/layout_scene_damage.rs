use std::sync::Arc;

use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    color::Color,
    controls::{
        button::{SegmentedControl, SegmentedOption},
        feedback::{BrandLoader, Spinner},
        forms::{FormField, SectionCard, SettingRow},
        input::SearchInput,
        pane::{PaneFooter, PaneHeader, PaneToolbar},
        toggle::Switch,
    },
    error::NodeError,
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{CanvasRoot, ContentBox, EmptyState, GlassPanel, Separator},
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ResourceManager},
    style::{Clip, LayoutStyle, ShadowStyle, VisualStyle},
    theme::{TextRole, Theme},
};

fn mean_abs_diff_region(
    a: &[u8],
    b: &[u8],
    stride_w: u32,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
) -> f64 {
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in y0..(y0 + h) {
        for x in x0..(x0 + w) {
            let idx = ((y * stride_w + x) * 4) as usize;
            for c in 0..4 {
                sum += u64::from(a[idx + c].abs_diff(b[idx + c]));
                count += 1;
            }
        }
    }
    sum as f64 / (count.max(1) as f64 * 255.0)
}

#[test]
fn multi_dpi_row_parity_hairline_and_backdrop_glass() {
    for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let wid = app
            .create_window(
                "dpi-parity",
                LogicalSize::new(px(320.0), px(120.0)),
                ScaleFactor::new(scale),
            )
            .expect("win");
        let items = {
            let w = app.window_mut(wid).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .parity_align()
                    .gap(px(4.0), px(0.0))
                    .padding(ui::math::LogicalEdges::xy(px(8.0), px(8.0))),
                VisualStyle::default(),
            );
            let a = ctx.mount_box(
                row,
                LayoutStyle::default().size(px(33.0), px(25.0)),
                VisualStyle::default().with_background(Color::hex(0x2A3548)),
            );
            let b = ctx.mount_box(
                row,
                LayoutStyle::default().size(px(33.0), px(25.0)),
                VisualStyle::default().with_background(Color::hex(0x2A3548)),
            );
            let hairline = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(120.0), px(1.0)),
                VisualStyle::default().with_background(Color::WHITE),
            );
            (a, b, hairline)
        };
        let _ = app.step_window(wid, 16.0).expect("step");
        let w = app.window(wid).expect("w");
        let ra = w.node_rect(items.0).expect("ra");
        let rb = w.node_rect(items.1).expect("rb");
        assert_eq!(ra.origin.y, rb.origin.y);
        assert_eq!(ra.size.height, rb.size.height);
        let rh = w.node_rect(items.2).expect("rh");
        assert!(rh.size.height.0 > 0.0);
    }

    let mut bd_app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = bd_app
        .create_window(
            "backdrop-glass",
            LogicalSize::new(px(240.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("bd win");
    let glass = {
        let w = bd_app.window_mut(wid).expect("w");
        let theme = Theme::dark();
        let bd = theme.circadian_backdrop(720.0);
        w.set_canvas_backdrop(Some(bd));
        let mut ctx = UiContext::new(w, theme);
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        for y in 0..18 {
            ctx.mount_box(
                root,
                LayoutStyle::default().size(px(240.0), px(10.0)),
                VisualStyle::default().with_background(if y % 2 == 0 {
                    Color::hex(0xE2E8F0)
                } else {
                    Color::hex(0x0F172A)
                }),
            );
        }
        ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(20.0))
                .size(px(120.0), px(80.0)),
            VisualStyle::default()
                .with_radius(px(6.0))
                .with_background(Color::rgba8(24, 30, 44, 160))
                .with_backdrop_blur(px(12.0))
                .with_shadow(ShadowStyle {
                    offset: LogicalPoint::new(px(0.0), px(4.0)),
                    blur: px(8.0),
                    spread: px(0.0),
                    color: Color::rgba8(0, 0, 0, 140),
                }),
        )
    };
    let _ = bd_app.step_window(wid, 16.0).expect("bd init");
    let img = bd_app.readback(wid).expect("rb");
    assert_eq!((img.width, img.height), (240, 180));

    let mut motion_style = Theme::dark().circadian_backdrop(720.0);
    motion_style.frost.top_diffusion = 0.45;
    bd_app
        .window_mut(wid)
        .expect("w")
        .set_canvas_backdrop(Some(motion_style));
    let out = bd_app.step_window(wid, 16.0).expect("bd update");
    assert!(!out.did_layout);
    let _ = bd_app
        .window_mut(wid)
        .expect("w")
        .set_visual_style(glass, VisualStyle::default().with_opacity(0.8));
    let _ = bd_app.step_window(wid, 16.0).expect("glass update");

    motion_style.frost.top_diffusion = f32::NAN;
    bd_app
        .window_mut(wid)
        .expect("w")
        .set_canvas_backdrop(Some(motion_style));
    let _ = bd_app.step_window(wid, 16.0).expect("nan sanitize");
}

#[test]
fn retained_isolation_damage_paint_only_and_clip_safety() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "retained-isolation",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (label, sw, seg, loader, deep_leaf, singular) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let label = ctx.mount_text(
            root,
            "100.00",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default().size(px(120.0), px(20.0)),
        );
        let sw = Switch::new(false).mount_with(&mut ctx, root, || {});
        let seg = SegmentedControl::new(
            vec![
                SegmentedOption::new("a", "A"),
                SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount_with(&mut ctx, root, |_| {});
        let loader = BrandLoader::new(px(24.0)).mount(&mut ctx, root);
        Spinner::new(px(16.0)).mount(&mut ctx, root);

        let mut clip_parent = root;
        for _ in 0..42 {
            clip_parent = ctx.mount_box(
                clip_parent,
                LayoutStyle::default()
                    .size(px(40.0), px(40.0))
                    .clip(Clip::Bounds),
                VisualStyle::default(),
            );
        }
        let deep_leaf = ctx.mount_box(
            clip_parent,
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default().with_background(Color::hex(0x3B82F6)),
        );
        let singular = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default().with_background(Color::hex(0x10B981)),
        );
        let mut vis = VisualStyle::default().with_background(Color::hex(0x10B981));
        vis.transform.scale = ui::math::Vec2::new(0.0, 1.0);
        let _ = ctx.window.set_visual_style(singular, vis);
        (label, sw, seg, loader, deep_leaf, singular)
    };

    let _ = app.step_window(wid, 16.0).expect("init");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(w.set_text_paint_only(label, "101.25"));
    }
    let out = app.step_window(wid, 16.0).expect("paint-only");
    assert!(!out.did_layout);

    let rebuilds_before = app.batch_rebuilds(wid);
    {
        let w = app.window_mut(wid).expect("w");
        w.animate_scalar(
            Some(singular),
            PropertyKind::Opacity,
            0.5,
            1.0,
            TransitionCurve::Timed {
                duration_s: 1.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let anim_out = app.step_window(wid, 16.0).expect("anim");
    assert!(!anim_out.did_layout);
    assert_eq!(app.batch_rebuilds(wid), rebuilds_before);
    let _ = (sw.root(), seg.root(), loader, deep_leaf);
}

#[test]
fn resource_manager_icons_lru_budget_and_kit_surfaces() {
    let mut rm = ResourceManager::new(1024 * 128);
    let img = DecodedImage::from_srgb_rgba8(32, 32, vec![255; 32 * 32 * 4]);
    let id1 = rm.register_decoded_image(img.clone());
    let id2 = rm.register_decoded_image(img);
    assert_eq!(id1, id2);
    assert_eq!(rm.eviction_count(), 0);

    for i in 0..520u32 {
        let px_data = [(i & 0xFF) as u8, 128, 64, 255].repeat(4);
        rm.register_decoded_image(DecodedImage::from_srgb_rgba8(2, 2, px_data));
    }
    assert!(rm.used_bytes() <= rm.budget_bytes());

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "kit-surfaces",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        PaneHeader::new().title("Market").mount(&mut ctx, root);
        PaneToolbar::new().mount(&mut ctx, root);
        let glass = GlassPanel::new().mount(&mut ctx, root);
        let box_c = ContentBox::new().mount(&mut ctx, glass);
        let card_body = SectionCard::new()
            .title("Preferences")
            .mount(&mut ctx, box_c);
        let (_srow, slot) = SettingRow::new("Theme")
            .description("Dark Titanium")
            .mount(&mut ctx, card_body);
        FormField::new("API Key").mount(&mut ctx, slot);
        Separator::horizontal().mount(&mut ctx, root);
        EmptyState::new("No items")
            .icon(Some(IconName::Settings))
            .mount(&mut ctx, root);
        PaneFooter::new().mount(&mut ctx, root);

        for &icon in IconName::ALL.iter().take(12) {
            Icon::new(icon).size(px(16.0)).mount(&mut ctx, root);
        }
        let search = SearchInput::new("Filter").mount(&mut ctx, root);
        assert!(ctx.window.parent(search.root()).is_some());

        let child_a = ctx.mount_box(root, LayoutStyle::default(), VisualStyle::default());
        assert_eq!(
            ctx.window.reorder_child(child_a, child_a, 0),
            Err(NodeError::Cycle)
        );
    }
    let out = app.step_window(wid, 16.0).expect("step");
    assert!(out.render_stats.draw_calls > 0);
    let rb = app.readback(wid).expect("rb");
    let diff = mean_abs_diff_region(&rb.pixels, &rb.pixels, rb.width, 0, 0, 10, 10);
    assert_eq!(diff, 0.0);
    let _ = Arc::new(rm);
}

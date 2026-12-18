use accesskit::{Action, ActionData, ActionRequest, NodeId as AkNodeId, TreeId};
use ui::{
    app::App,
    color::Color,
    controls::{overlay::ModalShell, tooltip::Tooltip},
    event::{ImeClause, ImeClauseKind, InputKind, Modifiers},
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{
            CanvasRoot, ContentBox, EmptyState, GlassPanel, Separator, StatusBeacon, VectorGlyph,
        },
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::Theme,
    tooltip::{TOOLTIP_SHOW_DELAY_S, TooltipContent},
};

#[test]
fn headless_roi_clock_ime_a11y_modal_gate_and_surfaces() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    assert!(headless.clock_s() >= 0.0);
    let _ = headless.app();
    let _ = headless.app_mut();
    let _ = headless.reactive();
    let _ = headless.reactive_mut();

    let wid = headless
        .create_window(
            "headless-full",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::new(1.25),
        )
        .expect("win");
    assert_eq!(headless.window_scale(wid), Some(ScaleFactor::new(1.25)));

    let (btn_node, tt_node, beacon_node, input_node) = {
        let (w, _rt) = headless.window_and_reactive_mut(wid).expect("win+rt");
        let theme = Theme::dark();
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(6.0)),
        );
        let gp = GlassPanel::new().mount(&mut ctx, root);
        let cb = ContentBox::new().mount(&mut ctx, gp);
        Separator::vertical().mount(&mut ctx, cb);
        let beacon = StatusBeacon::new(Color::hex(0x2EA043)).mount(&mut ctx, cb);
        StatusBeacon::new(Color::hex(0xF85149)).update_node(ctx.window, &ctx.theme, beacon);
        VectorGlyph::new(px(16.0), px(16.0), px(1.5), Color::WHITE)
            .stroke(
                vec![
                    LogicalPoint::new(px(2.0), px(2.0)),
                    LogicalPoint::new(px(14.0), px(14.0)),
                ],
                false,
            )
            .mount(&mut ctx, cb);
        EmptyState::new("Empty")
            .description("Nothing yet")
            .icon(Some(IconName::Settings))
            .mount(&mut ctx, gp);
        Icon::new(IconName::Settings)
            .size(px(16.0))
            .mount(&mut ctx, gp);

        let btn = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(32.0)),
            VisualStyle::default(),
        );
        ctx.set_a11y(btn, accesskit::Role::Button, "Submit", None);

        let tt_box = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(120.0), px(28.0)),
            VisualStyle::default(),
        );
        Tooltip::plain("Plain tip")
            .tabular_nums(true)
            .attach(&mut ctx, tt_box);
        Tooltip::rich(TooltipContent::rich("Rich", Vec::new())).attach(&mut ctx, btn);
        Tooltip::attach_dynamic(&mut ctx, beacon, || Some(TooltipContent::plain("Dynamic")));
        Tooltip::clear(ctx.window, beacon);
        Tooltip::attach_dynamic(&mut ctx, tt_box, || Some(TooltipContent::plain("Live")));

        let ti = ui::controls::input::TextInput::new("")
            .placeholder("Type")
            .width(px(140.0))
            .mount(&mut ctx, root);
        (btn, tt_box, beacon, ti)
    };

    let out = headless.step_window(wid, 16.0).expect("step");
    assert!(out.render_stats.draw_calls > 0);
    assert!(headless.inspect_scene(wid).is_some());
    assert!(!headless.dump_dom(wid).is_empty());
    assert!(!dump_dom_nodes(headless.window(wid).expect("w")).is_empty());
    assert!(headless.sample_motion(wid, btn_node).is_some());
    assert!(headless.portal_root(wid).is_some());

    let rb = headless.readback(wid).expect("rb");
    assert_eq!(rb.pixel_at(0, 0).len(), 4);
    let stats = rb.region_stats(0, 0, 20, 20, [0, 0, 0, 255], 0);
    let _ = stats.non_bg_ratio();
    let img_step = headless
        .render_to_image(wid, 16.0)
        .expect("render_to_image");
    let diff = rb.diff(&img_step, 4).expect("diff");
    let _ = diff.differing_ratio();
    let mut bad_img = img_step;
    bad_img.width = bad_img.width.saturating_add(1);
    assert!(rb.diff(&bad_img, 0).is_err());

    let png_path = std::env::temp_dir().join(format!("kytrix-ui-test-{}.png", std::process::id()));
    rb.save_png(&png_path).expect("save png");
    let _ = std::fs::remove_file(&png_path);

    let tt_rect = headless
        .window(wid)
        .expect("w")
        .node_rect(tt_node)
        .expect("tt rect");
    headless.inject_input(
        wid,
        InputKind::PointerMove {
            position: tt_rect.center(),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = headless.advance_to(wid, (TOOLTIP_SHOW_DELAY_S * 1000.0) + 100.0, 16.0);
    assert!(headless.active_tooltip(wid).is_some());
    let _ = headless.window(wid).expect("w").active_tooltip_label();
    headless
        .window_mut(wid)
        .expect("w")
        .refresh_active_tooltip();
    let _ = TooltipContent::from(smol_str::SmolStr::from("a"));
    let _ = TooltipContent::from("b");
    let _ = TooltipContent::from(String::from("c"));
    headless
        .window_mut(wid)
        .expect("w")
        .set_tooltip_style(Theme::dark().tooltip_style());
    headless.window_mut(wid).expect("w").remove_node(tt_node);
    headless.inject_input(wid, InputKind::PointerLeave);
    let _ = headless.step_until_idle(wid, 16.0, 30);

    let ti_r = headless
        .window(wid)
        .expect("w")
        .node_rect(input_node.root())
        .expect("ti_r");
    headless.click(wid, ti_r.center().x.0, ti_r.center().y.0);
    let _ = headless.step_window(wid, 16.0);
    assert!(headless.focused_node(wid).is_some());
    let _ = headless.focus_visible(wid);
    headless.ime_enable(wid);
    headless.ime_preedit(
        wid,
        "ni",
        Some(0..2),
        smallvec::smallvec![ImeClause {
            range: 0..2,
            kind: ImeClauseKind::Raw
        }],
        None,
    );
    assert!(headless.ime_snapshot(wid).is_some());
    headless.ime_commit(wid, "你", None);
    headless.ime_delete_surrounding(wid, 0, 0);
    headless.ime_cancel(wid);
    headless.ime_disable(wid);
    headless.type_text(wid, "ok");
    let _ = headless.step_window(wid, 16.0);

    headless.activate_a11y(wid);
    let init_upd = headless.take_a11y_update(wid).expect("init a11y");
    assert!(!init_upd.nodes.is_empty());
    let btn_ak = init_upd
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("Submit"))
        .map(|(id, _)| *id)
        .unwrap_or(AkNodeId(1));
    let _ = headless.dispatch_a11y_action(
        wid,
        ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: btn_ak,
            data: None,
        },
    );
    let _ = headless.dispatch_a11y_action(
        wid,
        ActionRequest {
            action: Action::SetValue,
            target_tree: TreeId::ROOT,
            target_node: btn_ak,
            data: Some(ActionData::Value("val".into())),
        },
    );

    {
        let w = headless.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        ModalShell::new("Gate").mount(&mut ctx, None);
    }
    let _ = headless.step_window(wid, 16.0);
    assert!(headless.focus_trap_depth(wid) >= 1);
    assert!(headless.active_focus_trap(wid).is_some());
    assert!(headless.open_overlay_count(wid) >= 1);
    assert!(headless.has_open_popups(wid));
    assert!(headless.top_popup_root(wid).is_some());
    let _ = headless.scroll(wid, 20.0, 20.0, 0.0, 20.0);
    let _ = headless.scroll_offset(wid, beacon_node);
    let _ = headless.scroll_viewport(wid, beacon_node);
    let _ = headless.scroll_content_size(wid, beacon_node);

    headless.deactivate_a11y(wid);
    assert!(headless.close_window(wid));
    assert!(headless.window(wid).is_none());

    let mut app = App::new();
    let app_wid = app.create_window(
        "retained-api",
        LogicalSize::new(px(120.0), px(80.0)),
        ScaleFactor::ONE,
    );
    assert!(app.window_mut(app_wid).is_some());
}

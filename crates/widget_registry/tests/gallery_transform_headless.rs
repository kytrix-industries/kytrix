use app_config::workspace::{
    PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio, WORKSPACES_SCHEMA_VERSION,
    WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
};
use i18n::language::codes::LanguageCode;
use smol_str::SmolStr;
use ui_core::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::theme::Appearance;
use widget::{
    descriptor::WidgetCategory,
    identity::{PaneId, WorkspaceId as WidgetWorkspaceId},
    pane::GalleryPhase,
    test_support::{
        WidgetTestHarness, assert_has_a11y_role, assert_no_visible_text_overlap, assert_not_blank,
        assert_region_changed, find_node_by_a11y,
    },
};
use widget_registry::build_registry;

fn quad_real_workspace() -> (WorkspacesDocument, PaneId, PaneId) {
    let tl = PaneId::generate();
    let tr = PaneId::generate();
    let bl = PaneId::generate();
    let br = PaneId::generate();
    let ws: WorkspaceId = WidgetWorkspaceId::generate();
    let registry = build_registry().expect("registry");

    let mk = |pane_id: PaneId, wid: &str| PaneSpec {
        id: pane_id,
        content: registry
            .get_by_str(wid)
            .expect("registered")
            .default_content(),
        follow_group: None,
    };

    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Vertical,
        ratio: SplitRatio::new(0.56).expect("ratio"),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Horizontal,
            ratio: SplitRatio::new(0.60).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane {
                pane: mk(tl.clone(), "kytrix.candlestick"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: mk(tr, "kytrix.order_book"),
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Horizontal,
            ratio: SplitRatio::new(0.55).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane {
                pane: mk(bl, "kytrix.watch_list"),
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: br.clone(),
                    content: PaneContentSpec::Empty,
                    follow_group: None,
                },
            }),
        }),
    };
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws.clone()),
        entries: vec![WorkspaceEntry {
            id: ws,
            name: SmolStr::new_static("GalleryIntegration"),
            layout,
        }],
    };
    (doc, tl, br)
}

#[test]
fn all_23_real_widgets_gallery_transform_sections_two_column_geometry_and_commit() {
    let (doc, tl, br) = quad_real_workspace();
    let mut h = WidgetTestHarness::for_workspace(
        build_registry().expect("registry"),
        doc,
        LogicalSize::new(px(1360.0), px(860.0)),
        HeadlessBackend::WgpuAuto,
        |_, _, _| {},
    );
    h.pump_until_idle(20);
    assert_no_visible_text_overlap(h.window());

    h.click_a11y(accesskit::Role::Button, "Choose from Gallery");
    h.pump_frame(16.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Opening);

    h.pump_frames(9, 18.0);
    let mid = h.manager.gallery_state(&h.registry);
    assert_eq!(mid.phase, GalleryPhase::Opening);
    assert_eq!(mid.pane_layer_opacity, 0.0);
    assert!(mid.gallery_layer_opacity > 0.1);
    let mid_img = h.readback();
    assert_not_blank(&mid_img);

    h.pump_frames(18, 20.0);
    let open = h.manager.gallery_state(&h.registry);
    assert_eq!(open.phase, GalleryPhase::Open);
    assert_eq!(open.visible_widget_count, 23);
    assert_eq!(open.total_widget_count, 23);
    h.pump_until_idle(10);
    assert_no_visible_text_overlap(h.window());
    assert_has_a11y_role(h.window(), accesskit::Role::ScrollView, "Widget Gallery");

    let texts = h.visible_texts();
    for cat in WidgetCategory::ALL {
        let title = h.host.language.text(cat.label_key());
        let desc = h.host.language.text(cat.description_key());
        assert!(
            texts.iter().any(|t| t.contains(title.as_str())),
            "missing section title {title}"
        );
        assert!(
            texts.iter().any(|t| t.contains(desc.as_str())),
            "missing section desc {desc}"
        );
    }

    let c_left = find_node_by_a11y(h.window(), accesskit::Role::Button, "Candlestick Chart")
        .expect("candlestick card");
    let c_right = find_node_by_a11y(h.window(), accesskit::Role::Button, "Order Book")
        .expect("order book card");
    assert!(
        (c_left.y - c_right.y).abs() <= 2.0,
        "2-column cards must share the same row Y: left={:.1} right={:.1}",
        c_left.y,
        c_right.y
    );
    assert!(
        c_left.x + c_left.width < c_right.x,
        "left column card must sit strictly left of right column card"
    );
    assert!(
        (c_left.width - c_right.width).abs() <= 2.0,
        "2-column cards must have equal widths: left={:.1} right={:.1}",
        c_left.width,
        c_right.width
    );

    let shelf_checks = [
        ("Market & Execution (6)", 6usize),
        ("Perpetual & Derivatives Analytics (5)", 5),
        ("Macro, Sentiment & Flows (5)", 5),
        ("On-Chain Wallets (3)", 3),
        ("Intelligence & Live Feeds (4)", 4),
    ];
    for (pill_label, expected) in shelf_checks {
        h.click_a11y(accesskit::Role::Button, pill_label);
        h.pump_frames(2, 16.0);
        assert_eq!(
            h.manager.gallery_state(&h.registry).visible_widget_count,
            expected,
            "pill {pill_label} count mismatch"
        );
    }
    h.click_a11y(accesskit::Role::Button, "All (23)");
    h.pump_frames(2, 16.0);
    assert_eq!(
        h.manager.gallery_state(&h.registry).visible_widget_count,
        23
    );

    h.click_a11y(
        accesskit::Role::TextInput,
        "Search widgets by name or capability...",
    );
    h.type_text("hyperliquid");
    h.pump_frames(2, 16.0);
    assert_eq!(h.manager.gallery_state(&h.registry).visible_widget_count, 2);
    h.click_a11y(accesskit::Role::Button, "Clear filters");
    h.pump_frames(2, 16.0);
    assert_eq!(
        h.manager.gallery_state(&h.registry).visible_widget_count,
        23
    );

    let dark_open = h.readback();
    assert_not_blank(&dark_open);
    h.set_appearance(Appearance::Light);
    h.set_language(LanguageCode::ZhCn);
    h.pump_frames(3, 16.0);
    let light_open = h.readback();
    assert_not_blank(&light_open);
    assert_region_changed(
        &dark_open,
        &light_open,
        LogicalRect::new(px(0.0), px(0.0), px(1360.0), px(860.0)),
        0.25,
    );
    assert_no_visible_text_overlap(h.window());

    h.set_appearance(Appearance::Dark);
    h.set_language(LanguageCode::En);
    h.pump_frames(2, 16.0);

    h.click_a11y(accesskit::Role::Button, "Intelligence & Live Feeds (4)");
    h.pump_frames(2, 16.0);
    h.click_a11y(accesskit::Role::Button, "News");
    h.pump_frame(16.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closing);
    h.pump_frames(20, 20.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closed);
    h.pump_until_idle(15);

    let doc_after = h.manager.snapshot_document();
    let json = serde_json::to_string(&doc_after).expect("serialize doc");
    assert!(
        json.contains("kytrix.news"),
        "committed News widget must be persisted in workspace layout"
    );

    {
        let (window, reactive) = h.headless.app.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .open_gallery(&tl, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_frames(24, 20.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Open);
    assert!(
        h.visible_texts().iter().any(|t| t == "Active"),
        "active widget badge must appear when editing a populated pane"
    );
    h.key_tap(KeyCode::Escape, Modifiers::empty());
    h.pump_frames(20, 20.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closed);
    h.pump_until_idle(15);
    assert_no_visible_text_overlap(h.window());

    let _ = br;
}

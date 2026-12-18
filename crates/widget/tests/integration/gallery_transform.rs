use i18n::locale::Locale;
use market_model::venue::CapabilityId;
use smol_str::SmolStr;
use ui::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    kit::icon::IconName,
    math::{LogicalSize, px},
    style::LayoutStyle,
    theme::TextRole,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    headless::{assertions, harness::WidgetHarness},
    identity::WidgetId,
    pane::gallery::state::GalleryPhase,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, WORKSPACES_SCHEMA_VERSION,
        WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
};

struct MockWidget<const TAG: u8>;

macro_rules! impl_mock_widget {
    ($tag:literal, $id:literal, $name:literal, $desc:literal, $cat:expr, $icon:expr, $role:expr) => {
        impl Widget for MockWidget<$tag> {
            type Config = ();
            type Warm = ();

            const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
                WidgetId::new_static($id),
                $name,
                $cat,
                $icon,
                WidgetConfigSchemaVersion::V1,
            )
            .with_description($desc)
            .with_instrument_role($role);

            fn mount(
                init: WidgetInit<Self::Config, Self::Warm>,
                ctx: &mut WidgetContext<'_>,
            ) -> Self {
                let text = ctx.host.language.text($name);
                let fg = ctx.ui.theme.palette.text_primary;
                ctx.ui.mount_text(
                    init.body_slot,
                    text,
                    TextRole::Body,
                    fg,
                    LayoutStyle::default(),
                );
                Self
            }

            fn config(&self) -> Self::Config {}
        }
    };
}

impl_mock_widget!(
    1,
    "kytrix.candlestick",
    "widget.names.candlestick",
    "widget.descriptions.candlestick",
    WidgetCategory::Market,
    IconName::Activity,
    InstrumentRole::None
);
impl_mock_widget!(
    2,
    "kytrix.watchlist",
    "widget.names.watchlist",
    "widget.descriptions.watchlist",
    WidgetCategory::Market,
    IconName::Eye,
    InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(CapabilityId::Tickers))
);
impl_mock_widget!(
    3,
    "kytrix.open_interest",
    "widget.names.open_interest",
    "widget.descriptions.open_interest",
    WidgetCategory::Derivatives,
    IconName::Activity,
    InstrumentRole::None
);
impl_mock_widget!(
    4,
    "kytrix.crypto_etf",
    "widget.names.crypto_etf",
    "widget.descriptions.crypto_etf",
    WidgetCategory::Macro,
    IconName::Activity,
    InstrumentRole::None
);
impl_mock_widget!(
    5,
    "kytrix.ethereum_wallet",
    "widget.names.ethereum_wallet",
    "widget.descriptions.ethereum_wallet",
    WidgetCategory::Wallets,
    IconName::Wallet,
    InstrumentRole::None
);
impl_mock_widget!(
    6,
    "kytrix.news",
    "widget.names.news",
    "widget.descriptions.news",
    WidgetCategory::Intelligence,
    IconName::Bell,
    InstrumentRole::None
);

fn build_mock_registry() -> WidgetRegistry {
    let mut reg = WidgetRegistry::new();
    reg.register_widget::<MockWidget<1>>().expect("reg1");
    reg.register_widget::<MockWidget<2>>().expect("reg2");
    reg.register_widget::<MockWidget<3>>().expect("reg3");
    reg.register_widget::<MockWidget<4>>().expect("reg4");
    reg.register_widget::<MockWidget<5>>().expect("reg5");
    reg.register_widget::<MockWidget<6>>().expect("reg6");
    reg
}

fn build_quad_workspace() -> (WorkspacesDocument, PaneId, PaneId, PaneId, PaneId) {
    let tl = PaneId::generate();
    let tr = PaneId::generate();
    let bl = PaneId::generate();
    let br = PaneId::generate();
    let ws = WorkspaceId::generate();
    let layout = WorkspaceLayout::Split {
        orientation: SplitOrientation::Vertical,
        ratio: SplitRatio::new(0.55).expect("ratio"),
        head: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Horizontal,
            ratio: SplitRatio::new(0.60).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: tl.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: None,
                    },
                    follow_group: None,
                },
            }),
            tail: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: tr.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.open_interest"),
                        config: None,
                    },
                    follow_group: None,
                },
            }),
        }),
        tail: Box::new(WorkspaceLayout::Split {
            orientation: SplitOrientation::Horizontal,
            ratio: SplitRatio::new(0.55).expect("ratio"),
            head: Box::new(WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: bl.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.watchlist"),
                        config: None,
                    },
                    follow_group: None,
                },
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
            name: SmolStr::new_static("Quad"),
            layout,
        }],
        widget_defaults: Default::default(),
    };
    (doc, tl, tr, bl, br)
}

fn texts_contain(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t.contains(needle))
}

#[test]
fn container_transform_expands_from_exact_pane_rect_and_commits_new_widget_on_collapse() {
    let (doc, _tl, _tr, _bl, br) = build_quad_workspace();
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        build_mock_registry(),
        doc,
        LogicalSize::new(px(1200.0), px(760.0)),
        HeadlessBackend::Auto,
        |_, _, _| {},
    );
    h.pump_until_idle(20);

    let br_container = h.manager.stage().pane_container(&br).expect("br container");
    let br_rect_before = h.rect_of(br_container);
    assert!(
        br_rect_before.origin.x.value() > 500.0 && br_rect_before.origin.y.value() > 350.0,
        "br pane must start in bottom-right quadrant: {:?}",
        br_rect_before
    );

    h.click_a11y(accesskit::Role::Button, "Choose from Gallery");
    h.pump_frame(16.0);

    let early = h.manager.gallery_state(&h.registry);
    assert_eq!(early.phase, GalleryPhase::Opening);
    assert_eq!(early.pane_id.as_ref(), Some(&br));
    let early_rect = early.morph_rect.expect("morph rect");
    assert!(
        early_rect.origin.x.value() > 100.0,
        "early opening morph rect must start near bottom-right pane, got {:?}",
        early_rect
    );
    assert!(
        early.pane_layer_opacity > 0.2 && early.gallery_layer_opacity == 0.0,
        "M3 fade-through early phase: pane={} gallery={}",
        early.pane_layer_opacity,
        early.gallery_layer_opacity
    );

    h.pump_frames(9, 18.0);
    let mid = h.manager.gallery_state(&h.registry);
    assert_eq!(mid.phase, GalleryPhase::Opening);
    assert_eq!(mid.pane_layer_opacity, 0.0);
    assert!(
        mid.gallery_layer_opacity > 0.1 && mid.gallery_layer_opacity < 0.99,
        "M3 fade-through mid phase should fade gallery in cleanly: {}",
        mid.gallery_layer_opacity
    );
    let mid_rect = mid.morph_rect.expect("mid rect");
    assert!(
        mid_rect.size.width.value() > early_rect.size.width.value()
            && mid_rect.size.height.value() > early_rect.size.height.value(),
        "container must expand monotonically: {:?} -> {:?}",
        early_rect,
        mid_rect
    );

    h.pump_frames(18, 20.0);
    let open = h.manager.gallery_state(&h.registry);
    assert_eq!(open.phase, GalleryPhase::Open);
    assert_eq!(open.visible_widget_count, 6);
    assert_eq!(open.total_widget_count, 6);
    assert_eq!(open.gallery_layer_opacity, 1.0);
    assert_eq!(open.pane_layer_opacity, 0.0);
    h.pump_until_idle(10);
    assertions::assert_no_visible_text_overlap(h.window());

    let texts = h.visible_texts();
    for cat in WidgetCategory::ALL {
        let title = h.host.language.text(cat.label_key());
        let desc = h.host.language.text(cat.description_key());
        assert!(
            texts_contain(&texts, title.as_str()),
            "missing section title {title} in {texts:?}"
        );
        assert!(
            texts_contain(&texts, desc.as_str()),
            "missing section description {desc}"
        );
    }

    h.click_a11y(accesskit::Role::Button, "Ethereum Wallet");
    h.pump_frame(16.0);
    let closing_early = h.manager.gallery_state(&h.registry);
    assert_eq!(closing_early.phase, GalleryPhase::Closing);
    assert!(
        closing_early.gallery_layer_opacity > 0.2 && closing_early.pane_layer_opacity == 0.0,
        "M3 collapse fade-through early phase: gallery={} pane={}",
        closing_early.gallery_layer_opacity,
        closing_early.pane_layer_opacity
    );

    h.pump_frames(9, 18.0);
    let closing_mid = h.manager.gallery_state(&h.registry);
    assert_eq!(closing_mid.phase, GalleryPhase::Closing);
    assert_eq!(closing_mid.gallery_layer_opacity, 0.0);
    assert!(
        closing_mid.pane_layer_opacity > 0.1,
        "new widget pane should fade in during second half of collapse: {}",
        closing_mid.pane_layer_opacity
    );

    h.pump_frames(18, 20.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closed);
    h.pump_until_idle(10);

    assert!(
        h.manager
            .stage()
            .pane_widget_ref::<MockWidget<5>>(&br)
            .is_some(),
        "br pane should now hold the newly selected Ethereum Wallet widget"
    );
    let br_container_after = h.manager.stage().pane_container(&br).expect("br after");
    let br_rect_after = h.rect_of(br_container_after);
    assert!(
        (br_rect_after.origin.x.value() - br_rect_before.origin.x.value()).abs() < 2.0
            && (br_rect_after.size.width.value() - br_rect_before.size.width.value()).abs() < 2.0,
        "returned pane rect must match original slot: before={:?} after={:?}",
        br_rect_before,
        br_rect_after
    );
}

#[test]
fn interrupt_opening_cancel_with_escape_and_window_resize_retargets_slot() {
    let (doc, _tl, tr, _bl, _br) = build_quad_workspace();
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        build_mock_registry(),
        doc,
        LogicalSize::new(px(1200.0), px(760.0)),
        HeadlessBackend::Auto,
        |_, _, _| {},
    );
    h.pump_until_idle(20);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .open_gallery(&tr, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_frames(4, 36.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Opening);

    h.key_tap(KeyCode::Escape, Modifiers::empty());
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closing);
    h.pump_frames(9, 45.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closed);
    assert!(
        h.manager
            .stage()
            .pane_widget_ref::<MockWidget<3>>(&tr)
            .is_some(),
        "cancel via Escape must preserve original widget"
    );

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .open_gallery(&tr, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_frames(9, 50.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Open);

    h.resize(960.0, 620.0);
    h.pump_frames(2, 16.0);

    h.click_a11y(accesskit::Role::Button, "Return");
    h.pump_frames(9, 45.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Closed);
    let tr_container = h.manager.stage().pane_container(&tr).expect("tr container");
    let tr_rect = h.rect_of(tr_container);
    assert!(
        tr_rect.origin.x.value() + tr_rect.size.width.value() <= 961.0
            && tr_rect.origin.y.value() + tr_rect.size.height.value() <= 621.0,
        "pane must land inside resized viewport: {:?}",
        tr_rect
    );
    h.pump_until_idle(10);
}

#[test]
fn search_filter_pills_narrow_layout_and_theme_locale_live_switch() {
    let (doc, tl, _tr, _bl, _br) = build_quad_workspace();
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        build_mock_registry(),
        doc,
        LogicalSize::new(px(1200.0), px(760.0)),
        HeadlessBackend::Auto,
        |_, _, _| {},
    );
    h.pump_until_idle(20);

    {
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
        assert!(
            h.manager
                .open_gallery(&tl, window, reactive, &h.registry, &h.host)
        );
    }
    h.pump_frames(9, 50.0);
    assert_eq!(h.manager.gallery_phase(), GalleryPhase::Open);

    h.click_a11y(accesskit::Role::Button, "On-Chain Wallets (1)");
    h.pump_frames(2, 16.0);
    assert_eq!(h.manager.gallery_state(&h.registry).visible_widget_count, 1);

    h.click_a11y(accesskit::Role::Button, "On-Chain Wallets (1)");
    h.pump_frames(2, 16.0);
    assert_eq!(h.manager.gallery_state(&h.registry).visible_widget_count, 6);

    h.click_a11y(
        accesskit::Role::TextInput,
        "Search widgets by name or capability...",
    );
    h.type_text("news");
    h.pump_frames(2, 16.0);
    assert_eq!(h.manager.gallery_state(&h.registry).visible_widget_count, 1);

    h.type_text("z");
    h.pump_frames(2, 16.0);
    assert_eq!(h.manager.gallery_state(&h.registry).visible_widget_count, 0);
    assert!(texts_contain(&h.visible_texts(), "No matching widgets"));

    h.click_a11y(accesskit::Role::Button, "Clear filters");
    h.pump_frames(2, 16.0);
    assert_eq!(h.manager.gallery_state(&h.registry).visible_widget_count, 6);

    let en_img = h.readback();
    h.set_language(Locale::ZhCn);
    h.pump_frames(3, 16.0);
    let zh_img = h.readback();
    assert!(
        en_img.diff(&zh_img, 10).expect("diff").differing_ratio() > 0.01,
        "Gallery must visibly update when language changes"
    );
    let zh_texts = h.visible_texts();
    assert!(texts_contain(&zh_texts, "部件库"));
    assert!(texts_contain(&zh_texts, "行情与盘口"));
    assert!(texts_contain(&zh_texts, "链上钱包监控"));

    h.resize(620.0, 760.0);
    h.pump_frames(3, 16.0);
    assertions::assert_no_visible_text_overlap(h.window());

    let all_pill = widget::headless::assertions::find_node_by_a11y(
        h.window(),
        accesskit::Role::Button,
        "全部 (6)",
    )
    .expect("all filter pill");
    let bar = h.window().parent(all_pill.id).expect("filter bar");
    assert!(
        h.window().scroll_max_offset(bar).x.value() > 10.0,
        "filter bar must overflow horizontally at narrow width"
    );
    let bx = all_pill.x + 20.0;
    let by = all_pill.y + all_pill.height * 0.5;
    h.wheel_px(bx, by, 0.0, 80.0, Modifiers::empty());
    assert!(h.window().scroll_offset(bar).x.value() > 0.0);
    h.wheel_px(bx, by, 0.0, -80.0, Modifiers::empty());
    assert!(h.window().scroll_offset(bar).x.value().abs() < 0.5);
    h.wheel_px(bx, by, 0.0, 60.0, Modifiers::SHIFT);
    assert!(h.window().scroll_offset(bar).x.value() > 0.0);
    h.pump_until_idle(10);

    h.resize(620.0, 320.0);
    h.pump_frames(4, 16.6);
    let body_vp = widget::headless::assertions::find_node_by_a11y(
        h.window(),
        accesskit::Role::ScrollView,
        "",
    )
    .expect("gallery body scroll viewport");
    let body_outer = h.window().parent(body_vp.id).expect("scroll area outer");
    let mut thumb_rect = None;
    let mut hit_rect = None;
    for c in h.window().children(body_outer) {
        let m = h.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                thumb_rect = Some(r);
            } else {
                hit_rect = Some(r);
            }
        }
    }
    let tr = thumb_rect.expect("gallery floating 3px thumb");
    let hr = hit_rect.expect("gallery floating hit target");
    assert!((tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    let drag_x = hr[0] + hr[2] * 0.5;
    let drag_y = hr[1] + hr[3] * 0.5;
    h.drag((drag_x, drag_y), (drag_x, drag_y + 80.0), 4);
    h.pump_frames(3, 16.6);
    assert!(
        h.window().scroll_offset(body_vp.id).y.value() > 10.0,
        "dragging gallery overlay scrollbar thumb must scroll body viewport"
    );
    assert_eq!(
        widget::headless::assertions::find_node_by_a11y(
            h.window(),
            accesskit::Role::ScrollView,
            ""
        )
        .expect("gallery body scroll viewport")
        .id,
        body_vp.id
    );
}

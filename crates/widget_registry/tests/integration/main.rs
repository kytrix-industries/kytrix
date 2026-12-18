use std::{collections::BTreeSet, fs, path::Path};

use i18n::locale::Locale;
use smol_str::SmolStr;
use ui::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
    theme::MarketColorScheme,
};
use widget::{
    descriptor::{InstrumentKindFilter, InstrumentRole, WidgetCategory},
    headless::{
        assertions::{
            assert_has_a11y_role, assert_no_visible_text_overlap, assert_non_zero_area,
            assert_not_blank, assert_region_changed, find_node_by_a11y,
        },
        harness::WidgetHarness,
    },
    identity::WidgetId,
    pane::gallery::state::GalleryPhase,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, WORKSPACES_SCHEMA_VERSION,
        WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
};
use widget_registry::catalogue::build_registry;

const PERPETUAL_METRICS_IDS: [&str; 5] = [
    "kytrix.open_interest",
    "kytrix.top_trader_account_ratio",
    "kytrix.top_trader_position_ratio",
    "kytrix.long_short_account_ratio",
    "kytrix.taker_volume",
];

#[test]
fn catalogue_registers_all_23_active_widgets_and_matches_crates_on_disk() {
    let registry = build_registry().expect("catalogue builds cleanly");
    assert_eq!(registry.len(), 23);
    assert!(
        registry
            .get(&WidgetId::new_static("kytrix.empty"))
            .is_none()
    );

    let mut tabbed_count = 0usize;
    let mut publish_only_count = 0usize;
    let mut none_count = 0usize;
    let mut registered_crates = BTreeSet::new();

    for reg in registry.iter() {
        let desc = reg.descriptor();
        assert_eq!(
            desc.config_schema_version,
            WidgetConfigSchemaVersion::V1,
            "{}",
            desc.id
        );
        match desc.instrument_role {
            InstrumentRole::Follow(spec) => {
                tabbed_count += 1;
                if PERPETUAL_METRICS_IDS.contains(&desc.id.as_str()) {
                    assert_eq!(spec.kind_filter, InstrumentKindFilter::PerpetualOnly);
                }
            }
            InstrumentRole::PublishOnly(_) => {
                publish_only_count += 1;
                assert_eq!(desc.id.as_str(), "kytrix.watchlist");
            }
            InstrumentRole::None => {
                none_count += 1;
            }
        }
        let crate_name = if PERPETUAL_METRICS_IDS.contains(&desc.id.as_str()) {
            "perpetual_metrics".to_owned()
        } else {
            desc.id
                .as_str()
                .strip_prefix("kytrix.")
                .expect("kytrix prefix")
                .to_owned()
        };
        registered_crates.insert(crate_name);
    }

    assert_eq!(tabbed_count, 8);
    assert_eq!(publish_only_count, 1);
    assert_eq!(none_count, 14);
    assert_eq!(registered_crates.len(), 19);

    assert_eq!(registry.by_category(WidgetCategory::Market).len(), 6);
    assert_eq!(registry.by_category(WidgetCategory::Derivatives).len(), 5);
    assert_eq!(registry.by_category(WidgetCategory::Macro).len(), 5);
    assert_eq!(registry.by_category(WidgetCategory::Wallets).len(), 3);
    assert_eq!(registry.by_category(WidgetCategory::Intelligence).len(), 4);

    let widgets_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .join("widgets");
    let mut disk_crates = BTreeSet::new();
    for entry in fs::read_dir(&widgets_dir).expect("read crates/widgets") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            disk_crates.insert(
                path.file_name()
                    .expect("crate dir name")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    assert_eq!(disk_crates, registered_crates);
}

#[test]
fn default_config_codec_round_trips_for_all_23_registered_widgets() {
    let ids: Vec<WidgetId> = build_registry()
        .expect("catalogue")
        .iter()
        .map(|reg| reg.descriptor().id.clone())
        .collect();
    assert_eq!(ids.len(), 23);

    for id in ids {
        let registry = build_registry().expect("catalogue");
        let reg = registry.get(&id).expect("registered");
        let expected_schema = reg.descriptor().config_schema_version;
        let default_content = reg.default_content();
        let default_json = serde_json::to_string(&default_content).expect("serialize default");
        let default_decoded: PaneContentSpec =
            serde_json::from_str(&default_json).expect("deserialize default");
        assert_eq!(default_decoded, default_content);

        let pane_id = PaneId::generate();
        let ws_id = WorkspaceId::generate();
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            active: Some(ws_id.clone()),
            entries: vec![WorkspaceEntry {
                id: ws_id,
                name: SmolStr::new_static("CodecGate"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_id,
                        content: default_content,
                        follow_group: None,
                    },
                },
            }],
            widget_defaults: Default::default(),
        };

        let mut harness = WidgetHarness::for_workspace(
            i18n_locales::catalog::embedded(),
            registry,
            doc,
            LogicalSize::new(px(960.0), px(600.0)),
            HeadlessBackend::Auto,
            |_, _, _| {},
        );
        let snapshot = harness.manager.snapshot_document();
        let WorkspaceLayout::Pane { ref pane } = snapshot.entries[0].layout else {
            panic!("expected single pane layout");
        };
        let PaneContentSpec::Widget {
            ref widget_id,
            ref config,
        } = pane.content
        else {
            panic!("expected widget content for {id}");
        };
        assert_eq!(widget_id.as_str(), id.as_str());
        let versioned = config
            .as_ref()
            .unwrap_or_else(|| panic!("{id} snapshot must encode VersionedWidgetConfig"));
        assert_eq!(versioned.schema_version, expected_schema);

        let snap_json = serde_json::to_string(&snapshot).expect("serialize snapshot");
        let decoded_doc: WorkspacesDocument =
            serde_json::from_str(&snap_json).expect("deserialize snapshot");
        assert_eq!(decoded_doc, snapshot);
    }
}

#[test]
fn every_registered_widget_translates_in_all_embedded_languages() {
    let i18n = i18n_locales::catalog::embedded();
    let languages = [Locale::En, Locale::ZhCn];

    let registry = build_registry().expect("catalogue");
    for cat in WidgetCategory::ALL {
        for key in [cat.label_key(), cat.description_key()] {
            for lang in languages {
                let translated = i18n.try_text(lang, key);
                assert!(
                    translated.is_some_and(|s| !s.trim().is_empty()),
                    "{cat:?} missing translation for key `{key}` in {lang:?}"
                );
            }
        }
    }
    for reg in registry.iter() {
        let desc = reg.descriptor();
        for key in std::iter::once(desc.display_name_key).chain(desc.description_key) {
            for lang in languages {
                let translated = i18n.try_text(lang, key);
                assert!(
                    translated.is_some_and(|s| !s.trim().is_empty()),
                    "{} missing translation for key `{key}` in {lang:?}",
                    desc.id
                );
            }
        }
    }
}

#[test]
fn all_23_widgets_mount_render_switch_theme_and_locale_and_settle_idle_headlessly() {
    let ids: Vec<WidgetId> = build_registry()
        .expect("catalogue")
        .iter()
        .map(|reg| reg.descriptor().id.clone())
        .collect();
    assert_eq!(ids.len(), 23);

    for id in ids {
        let registry = build_registry().expect("catalogue");
        let reg = registry.get(&id).expect("registered");
        let pane_id = PaneId::generate();
        let pane = PaneSpec {
            id: pane_id.clone(),
            content: reg.default_content(),
            follow_group: None,
        };
        let ws_id = WorkspaceId::generate();
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            active: Some(ws_id.clone()),
            entries: vec![WorkspaceEntry {
                id: ws_id,
                name: SmolStr::new_static("CatalogueGate"),
                layout: WorkspaceLayout::Pane { pane },
            }],
            widget_defaults: Default::default(),
        };

        let mut harness = WidgetHarness::for_workspace(
            i18n_locales::catalog::embedded(),
            registry,
            doc,
            LogicalSize::new(px(960.0), px(600.0)),
            HeadlessBackend::Auto,
            |_, _, _| {},
        );
        harness.pump_frames(3, 16.6);

        assert_eq!(
            harness.manager.stage().pane_follow_group(&pane_id),
            None,
            "{id} must default follow_group to None"
        );
        let container = harness
            .manager
            .stage()
            .pane_container(&pane_id)
            .expect("pane container");
        assert_non_zero_area(harness.window(), container);
        assert_no_visible_text_overlap(harness.window());
        assert_has_a11y_role(harness.window(), accesskit::Role::Group, "panel");

        let en_frame = harness.readback();
        assert_not_blank(&en_frame);

        harness.set_market_scheme(MarketColorScheme::Asia);
        harness.set_language(Locale::ZhCn);
        harness.pump_frames(2, 16.6);
        let zh_frame = harness.readback();
        assert_not_blank(&zh_frame);
        let full = LogicalRect::new(
            px(0.0),
            px(0.0),
            px(en_frame.width as f32),
            px(en_frame.height as f32),
        );
        assert_region_changed(&en_frame, &zh_frame, full, 0.001);
        assert_no_visible_text_overlap(harness.window());

        harness.set_market_scheme(MarketColorScheme::International);
        harness.set_language(Locale::En);
        harness.pump_until_idle(60);
    }
}

#[test]
fn plain_widgets_omit_default_chrome_title_and_split_headers_preserve_left_right_geometry() {
    let i18n = i18n_locales::catalog::embedded();
    let split_header_ids = [
        "kytrix.market_indices",
        "kytrix.shipping_chokepoints",
        "kytrix.volume_heatmap",
        "kytrix.prediction_market",
    ];
    let plain_entries: Vec<(WidgetId, &'static str)> = build_registry()
        .expect("catalogue")
        .iter()
        .filter(|reg| matches!(reg.descriptor().instrument_role, InstrumentRole::None))
        .map(|reg| {
            let desc = reg.descriptor();
            (desc.id.clone(), desc.display_name_key)
        })
        .collect();
    assert_eq!(plain_entries.len(), 14);

    let collect_subtree_texts = |w: &ui::app::Window, root: ui::tree::NodeId| -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Some(tc) = w.text_content(node) {
                out.push(tc.text.to_string());
            }
            for &ch in w.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        out
    };

    for (id, name_key) in plain_entries {
        let registry = build_registry().expect("catalogue");
        let reg = registry.get(&id).expect("registered");
        let pane_id = PaneId::generate();
        let pane = PaneSpec {
            id: pane_id.clone(),
            content: reg.default_content(),
            follow_group: None,
        };
        let ws_id = WorkspaceId::generate();
        let doc = WorkspacesDocument {
            schema_version: WORKSPACES_SCHEMA_VERSION,
            active: Some(ws_id.clone()),
            entries: vec![WorkspaceEntry {
                id: ws_id,
                name: SmolStr::new_static("HeaderContractGate"),
                layout: WorkspaceLayout::Pane { pane },
            }],
            widget_defaults: Default::default(),
        };
        let mut harness = WidgetHarness::for_workspace(
            i18n_locales::catalog::embedded(),
            registry,
            doc,
            LogicalSize::new(px(960.0), px(600.0)),
            HeadlessBackend::Auto,
            |_, _, _| {},
        );
        let chrome = harness
            .manager
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");

        for locale in [Locale::En, Locale::ZhCn] {
            harness.set_language(locale);
            harness.pump_frames(3, 16.6);
            let widget_title = i18n
                .try_text(locale, name_key)
                .expect("widget title translation");
            let header_texts = collect_subtree_texts(harness.window(), chrome.header_row);
            assert!(
                !header_texts.iter().any(|t| t == widget_title),
                "{id} in {locale:?} must not render default widget title `{widget_title}` in header_row: {header_texts:?}"
            );

            if split_header_ids.contains(&id.as_str()) {
                let slot_children = harness.window().children(chrome.header_slot);
                assert_eq!(
                    slot_children.len(),
                    2,
                    "{id} split header must mount leading and trailing boxes inside header_slot"
                );
                let leading_r = harness.rect_of(slot_children[0]);
                let trailing_r = harness.rect_of(slot_children[1]);
                assert!(
                    leading_r.origin.x.value() + leading_r.size.width.value()
                        <= trailing_r.origin.x.value() + 0.5,
                    "{id} in {locale:?} leading slot must sit strictly left of trailing slot: leading={leading_r:?} trailing={trailing_r:?}"
                );
                let leading_children = harness.window().children(slot_children[0]);
                let trailing_children = harness.window().children(slot_children[1]);
                if let (Some(&first_l), Some(&first_r)) =
                    (leading_children.first(), trailing_children.first())
                {
                    let lr = harness.rect_of(first_l);
                    let rr = harness.rect_of(first_r);
                    if lr.size.width.value() > 0.5 && rr.size.width.value() > 0.5 {
                        assert!(
                            lr.origin.x.value() + lr.size.width.value()
                                <= rr.origin.x.value() + 0.5,
                            "{id} in {locale:?} leading control must sit left of trailing control: l={lr:?} r={rr:?}"
                        );
                    }
                }
            }
        }
    }
}

fn quad_real_workspace() -> (WorkspacesDocument, PaneId, PaneId) {
    let tl = PaneId::generate();
    let tr = PaneId::generate();
    let bl = PaneId::generate();
    let br = PaneId::generate();
    let ws = WorkspaceId::generate();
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
                pane: mk(bl, "kytrix.watchlist"),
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
        widget_defaults: Default::default(),
    };
    (doc, tl, br)
}

#[test]
fn all_23_real_widgets_gallery_transform_sections_two_column_geometry_and_commit() {
    let (doc, tl, br) = quad_real_workspace();
    let mut h = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        build_registry().expect("registry"),
        doc,
        LogicalSize::new(px(1360.0), px(860.0)),
        HeadlessBackend::Auto,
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
    h.click_a11y(accesskit::Role::Button, "Clear search");
    h.pump_frames(2, 16.0);
    assert_eq!(
        h.manager.gallery_state(&h.registry).visible_widget_count,
        23
    );

    let en_open = h.readback();
    assert_not_blank(&en_open);
    h.set_language(Locale::ZhCn);
    h.pump_frames(3, 16.0);
    let zh_open = h.readback();
    assert_not_blank(&zh_open);
    assert_region_changed(
        &en_open,
        &zh_open,
        LogicalRect::new(px(0.0), px(0.0), px(1360.0), px(860.0)),
        0.01,
    );
    assert_no_visible_text_overlap(h.window());

    h.set_language(Locale::En);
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
        let (window, reactive) = h.headless.window_and_reactive_mut(h.win).expect("win");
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

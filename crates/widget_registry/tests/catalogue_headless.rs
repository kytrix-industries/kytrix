use std::{collections::BTreeSet, fs, path::Path};

use i18n::Locale;
use smol_str::SmolStr;
use ui::{
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
    theme::{Density, MarketColorScheme},
};
use widget::{
    descriptor::{InstrumentKindFilter, InstrumentRole, WidgetCategory},
    identity::{PaneId, WidgetId, WorkspaceId},
    persistence::{
        PaneSpec, WORKSPACES_SCHEMA_VERSION, WidgetConfigSchemaVersion, WorkspaceEntry,
        WorkspaceLayout, WorkspacesDocument,
    },
    test_support::{
        WidgetTestHarness, assert_has_a11y_role, assert_no_visible_text_overlap,
        assert_non_zero_area, assert_not_blank, assert_region_changed,
    },
};
use widget_registry::build_registry;

const PERPETUAL_STATS_IDS: [&str; 5] = [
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
                if PERPETUAL_STATS_IDS.contains(&desc.id.as_str()) {
                    assert_eq!(spec.kind_filter, InstrumentKindFilter::PerpetualOnly);
                }
            }
            InstrumentRole::PublishOnly(_) => {
                publish_only_count += 1;
                assert_eq!(desc.id.as_str(), "kytrix.watch_list");
            }
            InstrumentRole::None => {
                none_count += 1;
            }
        }
        let crate_name = if PERPETUAL_STATS_IDS.contains(&desc.id.as_str()) {
            "perpetual_statistics".to_owned()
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
fn every_registered_widget_translates_in_all_embedded_languages() {
    let i18n = i18n_locales::load_embedded().expect("embedded locales");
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

        let mut harness = WidgetTestHarness::for_workspace(
            registry,
            doc,
            LogicalSize::new(px(960.0), px(600.0)),
            HeadlessBackend::WgpuAuto,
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
        harness.set_density(Density::Compact);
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
        harness.set_density(Density::Balanced);
        harness.set_language(Locale::En);
        harness.pump_until_idle(60);
    }
}

#[test]
fn plain_widgets_omit_default_chrome_title_and_split_headers_preserve_left_right_geometry() {
    let i18n = i18n_locales::load_embedded().expect("embedded locales");
    let split_header_ids = [
        "kytrix.financial_index",
        "kytrix.global_shipping_chokepoint",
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
        let mut harness = WidgetTestHarness::for_workspace(
            registry,
            doc,
            LogicalSize::new(px(960.0), px(600.0)),
            HeadlessBackend::WgpuAuto,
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

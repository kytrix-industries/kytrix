use std::{collections::BTreeSet, fs, path::Path};

use app_config::{
    widget::WidgetConfigSchemaVersion,
    workspace::{
        PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceLayout, WorkspacesDocument,
    },
};
use i18n::language::codes::LanguageCode;
use smol_str::SmolStr;
use ui_core::{
    headless::HeadlessBackend,
    math::{LogicalRect, LogicalSize, px},
};
use ui_kit::theme::Appearance;
use widget::{
    descriptor::{InstrumentKindFilter, InstrumentRole, WidgetCategory},
    identity::{PaneId, WidgetId, WorkspaceId},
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
    let mut publish_highlight_count = 0usize;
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
            InstrumentRole::TabbedFollow(spec) => {
                tabbed_count += 1;
                if PERPETUAL_STATS_IDS.contains(&desc.id.as_str()) {
                    assert_eq!(spec.kind_filter, InstrumentKindFilter::PerpetualOnly);
                }
            }
            InstrumentRole::PublishAndHighlight(_) => {
                publish_highlight_count += 1;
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
    assert_eq!(publish_highlight_count, 1);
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
    let i18n = i18n::embedded::load().expect("embedded locales");
    let languages = i18n.languages();
    assert!(languages.contains(&LanguageCode::En));
    assert!(languages.contains(&LanguageCode::ZhCn));

    let registry = build_registry().expect("catalogue");
    for cat in WidgetCategory::ALL {
        for key in [cat.label_key(), cat.description_key()] {
            for &lang in &languages {
                let translated = i18n.try_translate(lang, key);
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
            for &lang in &languages {
                let translated = i18n.try_translate(lang, key);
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
        };

        let mut harness = WidgetTestHarness::for_workspace(
            registry,
            doc,
            LogicalSize::new(px(960.0), px(600.0)),
            HeadlessBackend::CpuReference,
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

        let dark_frame = harness.readback();
        assert_not_blank(&dark_frame);

        harness.set_appearance(Appearance::Light);
        harness.pump_frames(2, 16.6);
        let light_frame = harness.readback();
        assert_not_blank(&light_frame);
        let full = LogicalRect::new(
            px(0.0),
            px(0.0),
            px(dark_frame.width as f32),
            px(dark_frame.height as f32),
        );
        assert_region_changed(&dark_frame, &light_frame, full, 0.25);

        harness.set_language(LanguageCode::ZhCn);
        harness.pump_frames(2, 16.6);
        assert_no_visible_text_overlap(harness.window());

        harness.set_appearance(Appearance::Dark);
        harness.set_language(LanguageCode::En);
        harness.pump_until_idle(60);
    }
}

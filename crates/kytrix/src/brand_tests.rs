use std::collections::HashSet;

use ui::{
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName},
    math::{LogicalSize, ScaleFactor, px},
    theme::Theme,
};

use crate::brand::{BrandAsset, mount_brand_symbol, mount_brand_wordmark, rasterize_brand};

#[test]
fn brand_svgs_parse_rasterize_and_avoid_icon_id_collision() {
    let mut ids = HashSet::new();
    for asset in BrandAsset::ALL {
        let id = asset.resource_id();
        assert!(ids.insert(id));
        assert!(IconName::from_resource_id(id).is_none());
        let (w, h) = match asset {
            BrandAsset::Wordmark => (150, 30),
            BrandAsset::Symbol | BrandAsset::SymbolSmall => (64, 64),
        };
        let img = rasterize_brand(*asset, w, h);
        assert_eq!((img.width, img.height), (w, h));
        assert!(img.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
    }

    let clamped = rasterize_brand(BrandAsset::Symbol, 0, 2048);
    assert_eq!((clamped.width, clamped.height), (1, 1024));
}

#[test]
fn brand_mount_helpers_select_threshold_asset_and_wordmark_aspect() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win_id = headless
        .create_window(
            "Brand Mount Test",
            LogicalSize::new(px(320.0), px(160.0)),
            ScaleFactor::new(2.0),
        )
        .expect("headless window");
    let theme = Theme::dark();
    let tint = theme.palette.text_primary;

    let (small_node, large_node, wordmark_node) = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let mut ctx = UiContext::new(win, theme);
        let small = mount_brand_symbol(&mut ctx, root, px(24.0));
        let large = mount_brand_symbol(&mut ctx, root, px(36.0));
        let wordmark = mount_brand_wordmark(&mut ctx, root, px(20.0), tint);
        (small, large, wordmark)
    };

    headless.step_window(win_id, 16.0).expect("step");

    let win = headless.window(win_id).expect("win");
    assert_eq!(
        win.image_content(small_node)
            .expect("small img")
            .resource_id,
        BrandAsset::SymbolSmall.resource_id()
    );
    assert_eq!(
        win.image_content(large_node)
            .expect("large img")
            .resource_id,
        BrandAsset::Symbol.resource_id()
    );
    let wm_img = win.image_content(wordmark_node).expect("wordmark img");
    assert_eq!(wm_img.resource_id, BrandAsset::Wordmark.resource_id());
    assert_eq!(wm_img.tint, tint);
    let wm_rect = win.node_rect(wordmark_node).expect("wordmark rect");
    assert!((wm_rect.size.height.0 - 20.0).abs() <= 0.5);
    assert!((wm_rect.size.width.0 - 99.0).abs() <= 1.0);
}

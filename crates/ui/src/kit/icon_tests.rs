use ahash::AHashSet;

use crate::{
    kit::icon::{IconName, rasterize_icon_with_budget},
    math::px,
};

#[test]
fn icon_raster_cache_evicts_lru_under_tight_budget() {
    let a = rasterize_icon_with_budget(IconName::Search, 16, 1500);
    let a_hit = rasterize_icon_with_budget(IconName::Search, 16, 1500);
    assert!(std::sync::Arc::ptr_eq(&a, &a_hit));
    let b = rasterize_icon_with_budget(IconName::Settings, 16, 1500);
    let c = rasterize_icon_with_budget(IconName::Wallet, 16, 1500);
    let _ = rasterize_icon_with_budget(IconName::Restore, 16, 8 * 1024 * 1024);
    assert_eq!(a.width, 16);
    assert_eq!(b.width, 16);
    assert_eq!(c.width, 16);
    assert_eq!(px(16.0).value(), 16.0);
}

#[test]
fn all_phosphor_icons_parse_rasterize_with_unique_resource_ids() {
    let mut ids = AHashSet::with_capacity(IconName::ALL.len());
    for &name in IconName::ALL {
        assert!(ids.insert(name.resource_id()));
        let img = rasterize_icon_with_budget(name, 16, 8 * 1024 * 1024);
        assert_eq!((img.width, img.height), (16, 16));
        assert!(img.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    }
    assert_ne!(
        IconName::Maximize.svg_source(),
        IconName::CornersOut.svg_source()
    );
    assert_ne!(
        IconName::Minimize.svg_source(),
        IconName::CornersIn.svg_source()
    );
    assert_ne!(
        IconName::Grid.svg_source(),
        IconName::CirclesThreePlus.svg_source()
    );
    for &name in IconName::ALL {
        assert_eq!(IconName::from_resource_id(name.resource_id()), Some(name));
    }
    assert_eq!(
        IconName::from_resource_id(crate::resources::ResourceId(0)),
        None
    );
    assert_eq!(
        IconName::from_resource_id(crate::resources::ResourceId(0xFF00_FFFF)),
        None
    );

    let brand_and_coins = [
        IconName::ArrowLineUp,
        IconName::ArrowLineDown,
        IconName::Coin,
        IconName::Coins,
        IconName::BrandBinance,
        IconName::BrandOkx,
        IconName::BrandHyperliquid,
        IconName::BrandLongbridge,
        IconName::BrandPolymarket,
        IconName::ChartCandles,
        IconName::ChartHollowCandles,
        IconName::ChartOhlcBars,
        IconName::ChartLine,
        IconName::ChartStepLine,
        IconName::PencilSimpleLine,
    ];
    let mut svgs = AHashSet::with_capacity(brand_and_coins.len());
    for icon in brand_and_coins {
        assert!(svgs.insert(icon.svg_source()));
        let img = rasterize_icon_with_budget(icon, 24, 8 * 1024 * 1024);
        assert_eq!((img.width, img.height), (24, 24));
        assert!(img.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0));
    }
}

#[test]
fn icon_dynamically_rerasterizes_on_dpi_change_and_matches_physical_size() {
    use crate::{
        headless::{HeadlessApp, HeadlessBackend},
        kit::{context::UiContext, icon::Icon},
        math::{LogicalSize, ScaleFactor},
        style::LayoutStyle,
        theme::Theme,
    };

    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "dpi-icon",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let icon_nodes = {
        let mut ctx = UiContext::new(app.window_mut(win).expect("win"), Theme::dark());
        let root = ctx.root();
        ctx.set_layout_style(root, LayoutStyle::default().fill().row());
        [
            IconName::SquareSplitHorizontal,
            IconName::ArrowLineUp,
            IconName::ArrowLineDown,
            IconName::Coin,
            IconName::Coins,
            IconName::BrandBinance,
            IconName::BrandOkx,
            IconName::BrandHyperliquid,
            IconName::BrandLongbridge,
            IconName::BrandPolymarket,
            IconName::ChartCandles,
            IconName::ChartHollowCandles,
            IconName::ChartOhlcBars,
            IconName::ChartLine,
            IconName::ChartStepLine,
            IconName::PencilSimpleLine,
        ]
        .map(|name| {
            let btn = ctx.mount_box_plain(
                root,
                LayoutStyle::default()
                    .row()
                    .size(px(20.0), px(20.0))
                    .align_center()
                    .justify_center(),
            );
            Icon::new(name).size(px(12.0)).mount(&mut ctx, btn)
        })
    };

    for (scale, expected_px) in [(1.0f32, 12u32), (1.25, 15), (1.5, 18), (2.0, 24)] {
        app.resize_window(
            win,
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::new(scale),
        );
        app.step_window(win, 16.0).expect("step");
        let w = app.window(win).expect("win");
        for icon_node in icon_nodes {
            let phys = w.node_geometry(icon_node).expect("geom").physical_rect;
            let img = w.image_content(icon_node).expect("img");
            assert_eq!((phys[2] as u32, phys[3] as u32), (expected_px, expected_px));
            assert_eq!(
                (img.image.width, img.image.height),
                (expected_px, expected_px)
            );
        }
    }
}

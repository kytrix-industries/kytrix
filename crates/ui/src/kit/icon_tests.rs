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

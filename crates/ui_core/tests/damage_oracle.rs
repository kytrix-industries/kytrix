use ui_core::{
    math::{DevicePixelRatio, DeviceRect, LogicalPoint, LogicalRect, dp, px},
    node::{builder::NodeBuilder, id::NodeId, signal::Signal},
    paint::{
        color::Color,
        style::{PaintSpec, StylePatch},
    },
    test_support::{
        app::TestApp,
        damage_oracle::{
            DamageOracleError, DamageSet, TILE_HEIGHT, TILE_WIDTH, TileCoord,
            assert_diff_within_damage,
        },
        snapshot::{SnapshotImage, gpu_guard},
    },
};

const FRAME: (u32, u32) = (192, 96);

fn blank(width: u32, height: u32) -> SnapshotImage {
    SnapshotImage {
        width,
        height,
        rgba8: vec![0; (width * height * 4) as usize],
    }
}

fn with_pixel(mut image: SnapshotImage, x: u32, y: u32, pixel: [u8; 4]) -> SnapshotImage {
    let offset = ((y * image.width + x) * 4) as usize;
    image.rgba8[offset..offset + 4].copy_from_slice(&pixel);
    image
}

fn tile_columns(frame: (u32, u32)) -> u32 {
    frame.0.div_ceil(TILE_WIDTH)
}

fn neighbouring_tile(tile: TileCoord, frame: (u32, u32)) -> TileCoord {
    if tile.column + 1 < tile_columns(frame) {
        TileCoord {
            column: tile.column + 1,
            row: tile.row,
        }
    } else {
        TileCoord {
            column: tile.column - 1,
            row: tile.row,
        }
    }
}

#[test]
fn tile_boundaries_assign_each_changed_pixel_to_its_own_tile() {
    let changes = [
        (0, 0),
        (TILE_WIDTH - 1, 0),
        (TILE_WIDTH, 0),
        (0, TILE_HEIGHT - 1),
        (0, TILE_HEIGHT),
        (FRAME.0 - 1, FRAME.1 - 1),
    ];
    for (x, y) in changes {
        let before = blank(FRAME.0, FRAME.1);
        let after = with_pixel(before.clone(), x, y, [255, 0, 0, 255]);
        let expected = TileCoord::containing(x, y);
        let damage = DamageSet::partial(vec![expected.bounds(FRAME)]);
        let report = assert_diff_within_damage(&before, &after, &damage)
            .unwrap_or_else(|error| panic!("({x},{y}) 必须归属 tile {expected}：{error}"));
        assert_eq!(report.diff_tiles.len(), 1, "({x},{y})");
        assert_eq!(report.diff_tiles[0].tile, expected, "({x},{y})");
        assert_eq!(report.diff_tiles[0].changed_pixels, 1, "({x},{y})");
        assert_eq!(report.diff_tiles[0].max_channel_span, 255, "({x},{y})");
        assert_eq!(report.diff_tiles[0].bounds, expected.bounds(FRAME));
        assert_eq!(report.damage_tiles, vec![expected], "({x},{y})");
        assert!(report.over_damaged.is_empty(), "({x},{y})");
        assert!(report.is_covered(), "({x},{y})");

        let adjacent = neighbouring_tile(expected, FRAME);
        let wrong = DamageSet::partial(vec![adjacent.bounds(FRAME)]);
        let error = assert_diff_within_damage(&before, &after, &wrong)
            .expect_err("相邻 tile 的 damage 不得覆盖该像素");
        let DamageOracleError::MissingDamage { report } = error else {
            panic!("({x},{y}) 必须返回 MissingDamage：{error:?}");
        };
        assert_eq!(report.uncovered.len(), 1, "({x},{y})");
        assert_eq!(report.uncovered[0].diff.tile, expected, "({x},{y})");
        let nearest = report.uncovered[0]
            .nearest_damage
            .expect("有一份 damage 时必须给出最近归属");
        assert_eq!(nearest.index, 0, "({x},{y})");
        assert_eq!(nearest.separation_px, 1, "({x},{y}) 相邻 tile 相隔 1 px");
    }
}

#[test]
fn damage_without_visual_change_is_observed_but_not_rejected() {
    let before = blank(128, 64);
    let after = before.clone();
    let tile = TileCoord { column: 0, row: 0 };
    let damage = DamageSet::partial(vec![tile.bounds((128, 64))]);
    let report =
        assert_diff_within_damage(&before, &after, &damage).expect("damage 多报必须放行（只观测）");
    assert!(report.diff_tiles.is_empty());
    assert_eq!(report.damage_tiles, vec![tile]);
    assert_eq!(report.over_damaged, vec![tile]);
    assert!(report.is_covered());

    let full = assert_diff_within_damage(&before, &after, &DamageSet::full())
        .expect("整帧 damage 在无视觉变化时也必须放行");
    assert_eq!(full.damage_tiles.len(), 4);
    assert_eq!(full.over_damaged.len(), 4);
    assert!(full.diff_tiles.is_empty());
}

#[test]
fn visual_change_without_damage_must_fail_with_the_missing_tile() {
    let before = blank(80, 40);
    let after = with_pixel(before.clone(), 70, 35, [0, 255, 0, 255]);
    let error = assert_diff_within_damage(&before, &after, &DamageSet::empty())
        .expect_err("没有 damage 时视觉变化必须触发失败");
    let DamageOracleError::MissingDamage { report } = error else {
        panic!("空 damage 必须返回 MissingDamage：{error:?}");
    };
    assert_eq!(report.diff_tiles.len(), 1);
    assert_eq!(report.uncovered.len(), 1);
    assert_eq!(report.diff_tiles[0].tile, TileCoord::containing(70, 35));
    assert_eq!(report.uncovered[0].diff.tile, TileCoord::containing(70, 35));
    assert_eq!(report.uncovered[0].nearest_damage, None);
    assert_eq!(
        report.uncovered[0].diff.changed_bounds,
        DeviceRect::new(dp(70), dp(35), dp(71), dp(36))
    );
    let text = report.to_string();
    assert!(text.contains("(1,1)"), "报告必须含 tile 坐标：{text}");
    assert!(
        text.contains("1 changed pixels"),
        "报告必须含像素差摘要：{text}"
    );
    assert!(
        text.contains("no damage rect in this frame"),
        "报告必须说明缺失归属（没有任何 damage）：{text}"
    );
}

#[test]
fn a_partially_reported_frame_names_each_uncovered_tile() {
    let before = blank(FRAME.0, FRAME.1);
    let after = with_pixel(
        with_pixel(before.clone(), 10, 10, [255, 0, 0, 255]),
        150,
        70,
        [0, 255, 0, 255],
    );
    let left = TileCoord { column: 0, row: 0 };
    let damage = DamageSet::partial(vec![left.bounds(FRAME)]);
    let error = assert_diff_within_damage(&before, &after, &damage)
        .expect_err("只报左侧 tile 时必须少报右侧变化");
    let DamageOracleError::MissingDamage { report } = error else {
        panic!("少报必须返回 MissingDamage：{error:?}");
    };
    let right = TileCoord::containing(150, 70);
    assert_eq!(report.diff_tiles.len(), 2);
    assert_eq!(report.uncovered.len(), 1);
    assert_eq!(report.uncovered[0].diff.tile, right);
    assert_eq!(report.over_damaged, Vec::new());
    assert!(report.damage_tiles.contains(&TileCoord::containing(10, 10)));
    let nearest = report.uncovered[0]
        .nearest_damage
        .expect("有一份 damage 时必须给出最近归属");
    assert_eq!(nearest.index, 0);
    assert!(
        nearest.separation_px > 1,
        "远距离缺失必须报告像素间隔：{nearest}"
    );
    let text = report.to_string();
    assert!(text.contains("(2,2)"), "报告必须含缺失 tile 坐标：{text}");
    assert!(
        text.contains("nearest damage rect #0"),
        "报告必须含缺失归属：{text}"
    );
    assert!(
        text.contains("max channel span 255"),
        "报告必须含像素差摘要：{text}"
    );
}

#[test]
fn full_damage_covers_changes_in_every_tile() {
    let before = blank(100, 50);
    let after = with_pixel(
        with_pixel(before.clone(), 1, 1, [255, 0, 0, 255]),
        99,
        49,
        [0, 255, 0, 255],
    );
    let report = assert_diff_within_damage(&before, &after, &DamageSet::full())
        .expect("整帧 damage 必须覆盖所有变化");
    assert!(report.damage.is_full());
    assert_eq!(report.diff_tiles.len(), 2);
    assert_eq!(report.damage_tiles.len(), 4);
    assert_eq!(report.over_damaged.len(), 2);
    assert!(report.is_covered());
}

#[test]
fn mismatched_and_malformed_frames_are_typed_errors() {
    let small = blank(4, 4);
    let tall = blank(4, 5);
    assert_eq!(
        assert_diff_within_damage(&small, &tall, &DamageSet::empty()),
        Err(DamageOracleError::FrameSizeMismatch {
            before: (4, 4),
            after: (4, 5),
        })
    );

    let mut truncated = blank(4, 4);
    truncated.rgba8.truncate(60);
    assert!(matches!(
        assert_diff_within_damage(&truncated, &blank(4, 4), &DamageSet::empty()),
        Err(DamageOracleError::MalformedBuffer {
            frame: (4, 4),
            expected_bytes: 64,
            before_bytes: 60,
            after_bytes: 64,
        })
    ));
}

fn white() -> PaintSpec {
    PaintSpec {
        background: Color::WHITE,
        ..PaintSpec::default()
    }
}

fn window_root(app: &TestApp) -> NodeId {
    let window = app.window_id();
    app.app().window(window).expect("窗口").tree().root()
}

fn mount_backdrop(app: &mut TestApp) {
    let window = app.window_id();
    let root = app.app().window(window).expect("窗口").tree().root();
    let size = app.app().window(window).expect("窗口").size();
    let bounds = LogicalRect::from_origin_size(LogicalPoint::ZERO, size);
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    NodeBuilder::boxed()
        .layout_override(bounds)
        .paint(white())
        .build(tree, root)
        .expect("背景");
}

fn mount_bound_panel(
    app: &mut TestApp,
    root: NodeId,
    bounds: LogicalRect,
    color: Signal<Color>,
) -> NodeId {
    let window = app.window_id();
    let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
    NodeBuilder::boxed()
        .layout_override(bounds)
        .paint(white())
        .bind_style(move |cx| StylePatch {
            background: Some(*cx.read(&color)),
            ..StylePatch::default()
        })
        .build(tree, root)
        .expect("面板")
}

fn device_damage(bounds: LogicalRect) -> DeviceRect {
    let rect = DevicePixelRatio::ONE.to_covering_device_rect(bounds);
    DeviceRect::new(
        rect.x0 - dp(2),
        rect.y0 - dp(2),
        rect.x1 + dp(2),
        rect.y1 + dp(2),
    )
}

#[test]
fn a_recolored_node_stays_inside_the_recorded_damage() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    mount_backdrop(&mut app);
    let root = window_root(&app);
    let color = app.app_mut().signal(Color::WHITE);
    let panel = LogicalRect::new(px(100.0), px(80.0), px(120.0), px(64.0));
    let _ = mount_bound_panel(&mut app, root, panel, color);
    let _ = app.drain().expect("首帧");
    let before = app.read_pixels().expect("首帧离屏读回");
    assert!(app.app_mut().write(&color, Color::BLACK), "改色必须失效");
    let record = app.drain().expect("增量帧").clone();
    let after = app.read_pixels().expect("增量帧离屏读回");
    assert!(record.rendered, "改色必须出帧");
    assert!(
        !record.damage_full,
        "单节点改色不得整帧：{:?}",
        record.damage
    );
    let report = assert_diff_within_damage(&before, &after, &DamageSet::from_record(&record))
        .unwrap_or_else(|error| panic!("真实 damage 必须覆盖改色区域：{error}"));
    assert!(!report.diff_tiles.is_empty(), "改色必须产生像素差");
    let center = TileCoord::containing(160, 112);
    assert!(
        report.diff_tiles.iter().any(|diff| diff.tile == center),
        "面板中心的 tile 必须出现在 diff_tiles：{:?}",
        report.diff_tiles
    );
}

#[test]
fn two_dirty_regions_pass_only_when_the_damage_union_covers_both() {
    let _guard = gpu_guard();
    let mut app = TestApp::new();
    mount_backdrop(&mut app);
    let root = window_root(&app);
    let left_color = app.app_mut().signal(Color::WHITE);
    let right_color = app.app_mut().signal(Color::WHITE);
    let left = LogicalRect::new(px(80.0), px(80.0), px(96.0), px(64.0));
    let right = LogicalRect::new(px(560.0), px(400.0), px(96.0), px(64.0));
    let _ = mount_bound_panel(&mut app, root, left, left_color);
    let _ = mount_bound_panel(&mut app, root, right, right_color);
    let _ = app.drain().expect("首帧");
    let before = app.read_pixels().expect("首帧离屏读回");
    assert!(app.app_mut().write(&left_color, Color::BLACK));
    assert!(app.app_mut().write(&right_color, Color::BLACK));
    let record = app.drain().expect("增量帧").clone();
    let after = app.read_pixels().expect("增量帧离屏读回");
    assert!(!record.damage_full, "两个脏区不得整帧：{:?}", record.damage);
    assert!(
        record.damage.len() >= 2,
        "两个脏区必须给出至少两条 damage：{:?}",
        record.damage
    );
    let covered = assert_diff_within_damage(&before, &after, &DamageSet::from_record(&record))
        .unwrap_or_else(|error| panic!("damage 并集必须覆盖两个脏区：{error}"));
    let left_center = TileCoord::containing(128, 112);
    let right_center = TileCoord::containing(608, 432);
    for center in [left_center, right_center] {
        assert!(
            covered.diff_tiles.iter().any(|diff| diff.tile == center),
            "{center} 必须有像素差：{:?}",
            covered.diff_tiles
        );
    }

    let truncated = DamageSet::partial(vec![device_damage(left)]);
    let error = assert_diff_within_damage(&before, &after, &truncated)
        .expect_err("只保留左侧 damage 必须少报右侧变化");
    let DamageOracleError::MissingDamage { report } = error else {
        panic!("少报必须返回 MissingDamage：{error:?}");
    };
    assert!(
        report
            .uncovered
            .iter()
            .any(|missing| missing.diff.tile == right_center),
        "缺失 tile 必须包含右侧变化：{:?}",
        report.uncovered
    );
    assert!(
        !report
            .uncovered
            .iter()
            .any(|missing| missing.diff.tile == left_center),
        "左侧变化已被 damage 覆盖，不得出现在缺失 tile：{:?}",
        report.uncovered
    );
}

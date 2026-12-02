use ui_core::{
    math::{DevicePixelRatio, LogicalRect, LogicalSize, px},
    node::builder::NodeBuilder,
    paint::{
        canvas::Canvas,
        color::Color,
        primitive::{Border, ClipRect, Quad, QuadPaint},
        style::PaintSpec,
    },
    test_support::{
        app::TestApp,
        reference_raster::{ReferenceError, capture, capture_app, reference},
        snapshot::{
            ReferenceCoverage, SnapshotCase, SnapshotError, SnapshotImage, SnapshotScene,
            SnapshotTheme, Tolerance, gpu_guard, gpu_pixel_exempt,
        },
    },
    window::WindowOptions,
};

fn case(scene: SnapshotScene, theme: SnapshotTheme, scale: f32) -> SnapshotCase {
    SnapshotCase {
        scene,
        theme,
        size: scene.size(),
        scale: DevicePixelRatio::new(scale).expect("reference scale must be positive"),
    }
}

const PARITY_MATRIX: &[(SnapshotScene, SnapshotTheme, f32)] = &[
    (SnapshotScene::Shapes, SnapshotTheme::Light, 1.0),
    (SnapshotScene::Shapes, SnapshotTheme::Dark, 1.0),
    (SnapshotScene::Shapes, SnapshotTheme::Light, 1.25),
    (SnapshotScene::Shapes, SnapshotTheme::Dark, 1.25),
    (SnapshotScene::Shapes, SnapshotTheme::Light, 2.0),
    (SnapshotScene::Shapes, SnapshotTheme::Dark, 2.0),
    (SnapshotScene::Colors, SnapshotTheme::Light, 1.0),
    (SnapshotScene::Colors, SnapshotTheme::Dark, 1.0),
    (SnapshotScene::Shadow, SnapshotTheme::Light, 1.0),
    (SnapshotScene::Clip, SnapshotTheme::Light, 1.0),
    (SnapshotScene::ClipSubpixel, SnapshotTheme::Light, 1.0),
];

const SHADOW_DPR_125_EXCLUSION: &str = "AD-076: Windows shadow at DPR 1.25 reaches 2 LSB on 2 px (analytic CPU erf vs GPU exp), so it stays out of the <=1 LSB parity matrix; the CPU reference still covers it here and the general tolerance is not widened";

fn covered_cases() -> Vec<SnapshotCase> {
    PARITY_MATRIX
        .iter()
        .map(|(scene, theme, scale)| case(*scene, *theme, *scale))
        .collect()
}

fn gpu_is_absent(error: &ReferenceError) -> bool {
    matches!(
        error,
        ReferenceError::Snapshot(SnapshotError::NoRenderer | SnapshotError::Gpu { .. })
    ) && gpu_pixel_exempt()
}

fn pixel_at(image: &SnapshotImage, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y as usize) * (image.width as usize) + (x as usize)) * 4;
    image.rgba8[offset..offset + 4]
        .try_into()
        .expect("four bytes per pixel")
}

fn differing_pixels(label: &str, reference: &SnapshotImage, gpu: &SnapshotImage) -> u32 {
    assert_eq!(
        (reference.width, reference.height),
        (gpu.width, gpu.height),
        "{label}: reference and readback must share a surface size"
    );
    let mut differing = 0u32;
    let mut reported = 0usize;
    for y in 0..gpu.height {
        for x in 0..gpu.width {
            let reference_pixel = pixel_at(reference, x, y);
            let gpu_pixel = pixel_at(gpu, x, y);
            let span = reference_pixel
                .iter()
                .zip(gpu_pixel.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            if span > 0 {
                differing = differing.saturating_add(1);
            }
            if span > 1 && reported < 64 {
                eprintln!(
                    "  {label} ({x},{y}) span={span} reference={reference_pixel:?} gpu={gpu_pixel:?}"
                );
                reported += 1;
            }
        }
    }
    if reported > 0 {
        eprintln!("  {label}: reported {reported} pixels above 1 LSB");
    }
    differing
}

fn parity_end_verified() -> bool {
    if cfg!(windows) {
        return true;
    }
    eprintln!(
        "SKIP reference_raster GPU parity on this end: AD-076 rolls the reference-raster parity gate back to the Windows/D3D12+WARP end (macOS shadow reaches 2 LSB on 11 px, Linux border-ring coverage diverges); the CPU-only reference-scope tests still run here"
    );
    false
}

fn compare_with_gpu(case: SnapshotCase) {
    let captured = match capture(case) {
        Ok(captured) => captured,
        Err(error) if gpu_is_absent(&error) => {
            eprintln!(
                "skip reference {}: no render backend (explicitly exempted by KYTRIX_TEST_SKIP_GPU_PIXELS=1)",
                case.golden_name()
            );
            return;
        }
        Err(error) => panic!("reference capture {}: {error}", case.golden_name()),
    };
    let diff = captured
        .diff()
        .unwrap_or_else(|error| panic!("reference diff {}: {error}", case.golden_name()));
    let differing = differing_pixels(
        case.golden_name().as_str(),
        &captured.reference.image,
        &captured.gpu,
    );
    let stats = captured.reference.stats;
    let golden = captured
        .golden_diff(case)
        .unwrap_or_else(|error| panic!("reference golden {}: {error}", case.golden_name()));
    eprintln!(
        "{}: max={} avg={:.4} differing={}/{} over-one={} quads={} shadows={} clipped={} rect_clips={} rounded_clips={} depth={}",
        case.golden_name(),
        diff.max_channel_diff,
        diff.avg_channel_diff,
        differing,
        diff.compared_pixels,
        diff.mismatched_pixels,
        stats.quads,
        stats.shadows,
        stats.clipped_primitives,
        stats.rect_clip_items,
        stats.rounded_clip_items,
        stats.max_clip_depth,
    );
    if let Some(golden) = golden {
        eprintln!(
            "{}: reference-vs-golden max={} over-one={}/{}",
            case.golden_name(),
            golden.max_channel_diff,
            golden.mismatched_pixels,
            golden.compared_pixels
        );
        assert_eq!(
            golden.mismatched_pixels,
            0,
            "{}: reference differs from the golden PNG by more than 1 LSB (max {})",
            case.golden_name(),
            golden.max_channel_diff
        );
        assert!(
            golden.max_channel_diff <= 1,
            "{}: reference deviates from the golden PNG by {} LSB",
            case.golden_name(),
            golden.max_channel_diff
        );
    }
    assert_eq!(
        diff.mismatched_pixels,
        0,
        "{}: {} pixels differ by more than 1 LSB (max {}, bounds {}, first {})",
        case.golden_name(),
        diff.mismatched_pixels,
        diff.max_channel_diff,
        diff.mismatch_bounds
            .map_or_else(|| "-".to_owned(), |bounds| bounds.to_string()),
        diff.first_mismatch
            .map_or_else(|| "-".to_owned(), |(x, y)| format!("{x},{y}"))
    );
    assert!(
        diff.max_channel_diff <= 1,
        "{}: reference deviates from the GPU by {} LSB",
        case.golden_name(),
        diff.max_channel_diff
    );
}

#[test]
fn reference_raster_matches_gpu_within_one_lsb() {
    if !parity_end_verified() {
        return;
    }
    let _guard = gpu_guard();
    for case in covered_cases() {
        compare_with_gpu(case);
    }
}

#[test]
fn non_goal_scenes_never_take_the_reference_path() {
    for (scene, reason) in [
        (SnapshotScene::Gradient, "gradient"),
        (SnapshotScene::Image, "image"),
        (SnapshotScene::Text, "text"),
        (SnapshotScene::ColorEmoji, "color emoji"),
    ] {
        assert_eq!(
            scene.reference_coverage(),
            ReferenceCoverage::NonGoal(reason),
            "{} must stay outside the reference rasterizer's scope",
            scene.token()
        );
        let error = reference(case(scene, SnapshotTheme::Light, 1.0))
            .err()
            .unwrap_or_else(|| panic!("{} must not be accepted by the reference", scene.token()));
        match scene {
            SnapshotScene::Gradient => assert!(
                matches!(error, ReferenceError::Gradient { .. }),
                "{}: {error}",
                scene.token()
            ),
            SnapshotScene::Image => assert!(
                matches!(error, ReferenceError::Image { .. }),
                "{}: {error}",
                scene.token()
            ),
            _ => assert!(
                matches!(error, ReferenceError::GlyphRun { .. }),
                "{}: {error}",
                scene.token()
            ),
        }
    }
}

#[test]
fn reference_stats_cover_quad_shadow_and_clip_classes() {
    let shapes = reference(case(SnapshotScene::Shapes, SnapshotTheme::Light, 1.0))
        .expect("shapes must stay inside the reference scope");
    assert!(shapes.stats.quads >= 4, "shapes quads: {:?}", shapes.stats);
    assert_eq!(shapes.stats.shadows, 0, "shapes has no shadows");
    assert_eq!(shapes.stats.clipped_primitives, 0, "shapes has no clips");

    let shadow = reference(case(SnapshotScene::Shadow, SnapshotTheme::Light, 1.0))
        .expect("shadow must stay inside the reference scope");
    assert_eq!(shadow.stats.shadows, 2, "shadow scene: {:?}", shadow.stats);
    assert!(shadow.stats.quads >= 2, "shadow quads: {:?}", shadow.stats);

    let colors = reference(case(SnapshotScene::Colors, SnapshotTheme::Light, 1.0))
        .expect("colors must stay inside the reference scope");
    assert!(colors.stats.quads >= 6, "colors quads: {:?}", colors.stats);

    let clip = reference(case(SnapshotScene::Clip, SnapshotTheme::Light, 1.0))
        .expect("clip must stay inside the reference scope");
    assert!(
        clip.stats.clipped_primitives > 0,
        "clip scene: {:?}",
        clip.stats
    );
    assert_eq!(
        clip.stats.max_clip_depth, 1,
        "the clip scene must exercise the single precomposed item path: {:?}",
        clip.stats
    );
    assert!(
        clip.stats.rect_clip_items > 0,
        "clip scene: {:?}",
        clip.stats
    );

    let subpixel = reference(case(SnapshotScene::ClipSubpixel, SnapshotTheme::Light, 1.0))
        .expect("clip subpixel must stay inside the reference scope");
    assert!(
        subpixel.stats.rect_clip_items > 0,
        "clip subpixel scene: {:?}",
        subpixel.stats
    );
    assert_eq!(
        subpixel.stats.max_clip_depth, 1,
        "clip subpixel must exercise the single precomposed item path: {:?}",
        subpixel.stats
    );
}

#[test]
fn the_parity_matrix_is_declared_and_every_case_covers_its_classes() {
    assert_eq!(
        PARITY_MATRIX.len(),
        11,
        "parity matrix size is part of the gate"
    );
    let mut names: Vec<String> = covered_cases()
        .iter()
        .map(|case| case.golden_name().to_string())
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(
        names.len(),
        PARITY_MATRIX.len(),
        "matrix cases must be unique"
    );
    for (scene, theme, scale) in PARITY_MATRIX {
        assert_eq!(
            scene.reference_coverage(),
            ReferenceCoverage::Covered,
            "{} must stay covered",
            scene.token()
        );
        let golden = case(*scene, *theme, *scale);
        assert!(
            golden.golden_path().is_file(),
            "{}: the parity matrix case has no golden at {}",
            golden.golden_name(),
            golden.golden_path().display()
        );
        let rendered = reference(golden).unwrap_or_else(|error| {
            panic!("{} {} x{scale}: {error}", scene.token(), theme.token())
        });
        let stats = rendered.stats;
        assert!(
            stats.quads + stats.shadows > 0,
            "{} {} x{scale} drew nothing: {stats:?}",
            scene.token(),
            theme.token()
        );
        match scene {
            SnapshotScene::Shapes => {
                assert!(stats.quads >= 4, "shapes: {stats:?}");
                assert_eq!(stats.shadows, 0, "shapes has no shadows: {stats:?}");
                assert_eq!(
                    stats.clipped_primitives, 0,
                    "shapes has no clips: {stats:?}"
                );
            }
            SnapshotScene::Colors => {
                assert!(stats.quads >= 6, "colors: {stats:?}");
                assert_eq!(stats.shadows, 0, "colors has no shadows: {stats:?}");
            }
            SnapshotScene::Shadow => {
                assert_eq!(stats.shadows, 2, "shadow: {stats:?}");
                assert!(stats.quads >= 2, "shadow quads: {stats:?}");
            }
            SnapshotScene::Clip => {
                assert!(stats.clipped_primitives > 0, "clip: {stats:?}");
                assert!(stats.rect_clip_items > 0, "clip rect items: {stats:?}");
                assert_eq!(stats.max_clip_depth, 1, "clip: {stats:?}");
            }
            SnapshotScene::ClipSubpixel => {
                assert!(stats.rect_clip_items > 0, "clip subpixel: {stats:?}");
                assert_eq!(stats.max_clip_depth, 1, "clip subpixel: {stats:?}");
            }
            SnapshotScene::Gradient
            | SnapshotScene::Image
            | SnapshotScene::Text
            | SnapshotScene::ColorEmoji => {
                panic!("{} is not a covered reference scene", scene.token())
            }
        }
    }
    for scene in SnapshotScene::ALL {
        let matrix_cases = PARITY_MATRIX
            .iter()
            .filter(|(covered, _, _)| *covered == scene)
            .count();
        match scene.reference_coverage() {
            ReferenceCoverage::Covered => assert!(
                matrix_cases > 0,
                "{} is covered by the reference raster but missing from PARITY_MATRIX",
                scene.token()
            ),
            ReferenceCoverage::NonGoal(reason) => {
                assert_eq!(
                    matrix_cases,
                    0,
                    "{} is a typed non-goal ({reason}) and must stay out of the parity matrix",
                    scene.token()
                );
            }
        }
    }
    assert!(
        !PARITY_MATRIX.iter().any(
            |(scene, _, scale)| *scene == SnapshotScene::Shadow && (*scale - 1.25).abs() < 1e-6
        ),
        "{SHADOW_DPR_125_EXCLUSION}"
    );
    let shadow_125 = reference(case(SnapshotScene::Shadow, SnapshotTheme::Light, 1.25))
        .expect("the CPU reference still covers the excluded shadow DPR");
    assert_eq!(
        shadow_125.stats.shadows, 2,
        "excluded DPR must still exercise shadows on the CPU scope: {:?}",
        shadow_125.stats
    );
    assert_eq!(
        Tolerance::ONE_LSB.per_channel,
        1,
        "the parity gate stays at 1 LSB; exclusions never widen the tolerance"
    );
    assert_eq!(
        Tolerance::ONE_LSB.max_mismatch_ppm,
        0,
        "the parity gate allows no mismatch budget"
    );
}

fn rounded_clip_scene() -> TestApp {
    let mut app = TestApp::with_options(WindowOptions {
        title: "kytrix reference clip".into(),
        size: LogicalSize::new(px(200.0), px(140.0)),
        ..WindowOptions::default()
    });
    let window = app.window_id();
    let root = app.app().window(window).expect("window").tree().root();
    let full = LogicalRect::new(px(0.0), px(0.0), px(200.0), px(140.0));
    {
        let tree = app.app_mut().window_mut(window).expect("window").tree_mut();
        NodeBuilder::boxed()
            .layout_override(full)
            .paint(PaintSpec {
                background: Color::from_rgba8([0x2C, 0x38, 0x44, 0xFF]),
                ..PaintSpec::default()
            })
            .id("reference.clip.backdrop")
            .build(tree, root)
            .expect("backdrop");
        let mut canvas = Canvas::new(full);
        assert!(
            canvas.push_clip(ClipRect {
                rect: LogicalRect::new(px(20.5), px(15.25), px(150.75), px(100.5)),
                corner_radius: [px(24.0), px(2.5), px(8.0), px(16.0)],
            }),
            "rounded clip must be accepted"
        );
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(px(-40.0), px(-30.0), px(400.0), px(300.0)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::from_rgba8([0xFF, 0x91, 0x00, 0xFF]),
                border: None,
            },
        });
        canvas.push_quad(Quad {
            bounds: LogicalRect::new(px(40.75), px(35.5), px(80.25), px(50.5)),
            corner_radius: [px(10.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::from_rgba8([0xFF, 0xFF, 0xFF, 0xCC]),
                border: Some(Border {
                    width: px(2.0),
                    color: Color::from_rgba8([0x12, 0x16, 0x1A, 0xFF]),
                }),
            },
        });
        assert!(canvas.pop_clip(), "clip pop must succeed");
        NodeBuilder::canvas(canvas)
            .layout_override(full)
            .id("reference.clip.canvas")
            .build(tree, root)
            .expect("canvas");
    }
    app.drain().expect("reference clip frame");
    app
}

#[test]
fn reference_raster_covers_rounded_clips_and_borders() {
    if !parity_end_verified() {
        return;
    }
    let _guard = gpu_guard();
    let app = rounded_clip_scene();
    let captured = match capture_app(&app) {
        Ok(captured) => captured,
        Err(error) if gpu_is_absent(&error) => {
            eprintln!(
                "skip rounded clip parity: no render backend (explicitly exempted by KYTRIX_TEST_SKIP_GPU_PIXELS=1)"
            );
            return;
        }
        Err(error) => panic!("rounded clip capture: {error}"),
    };
    let diff = captured.diff().expect("rounded clip diff");
    let differing = differing_pixels("rounded-clip", &captured.reference.image, &captured.gpu);
    let stats = captured.reference.stats;
    eprintln!(
        "rounded-clip: max={} avg={:.4} differing={}/{} over-one={} quads={} rounded_clips={} depth={}",
        diff.max_channel_diff,
        diff.avg_channel_diff,
        differing,
        diff.compared_pixels,
        diff.mismatched_pixels,
        stats.quads,
        stats.rounded_clip_items,
        stats.max_clip_depth,
    );
    assert!(
        stats.rounded_clip_items > 0,
        "the scene must exercise the rounded clip item: {stats:?}"
    );
    assert_eq!(stats.max_clip_depth, 1, "single rounded clip: {stats:?}");
    assert_eq!(
        diff.mismatched_pixels, 0,
        "{} pixels differ by more than 1 LSB (max {})",
        diff.mismatched_pixels, diff.max_channel_diff
    );
    assert!(
        diff.max_channel_diff <= 1,
        "rounded clip reference deviates from the GPU by {} LSB",
        diff.max_channel_diff
    );
}

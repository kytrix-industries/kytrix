use bytes::Bytes;
use ui_core::{
    animation::{AnalyticSpring, AnimationTimeline, PropertyKind, SpringConfig, TransitionCurve},
    chart::{BarInstance, ChartContent, ColoredMesh, HeatmapGrid, PolylineLayer, TessellatedChart},
    color::Color,
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::{LogicalPoint, LogicalRect, ScaleFactor, px},
    resources::{DecodedImage, ResourceManager, ResourceState},
    text::{
        GlyphAtlas, GlyphKey, RasterMode, TextBuffer, TextEditor, TextOverflow, TextShaper,
        TextStyle,
    },
};

#[test]
fn fast_digits_and_cjk_ellipsis_and_subrect_atlas_upload() {
    let mut shaper = TextShaper::new();
    let ticker_style = TextStyle::default()
        .with_size(px(14.0))
        .with_tabular_nums(true);
    let shaped_num = shaper.shape("64,231.85", &[], &ticker_style, Some(200.0));
    assert!(shaped_num.width > 0.0);
    assert!(shaped_num.height > 0.0);
    assert_eq!(shaped_num.lines.len(), 1);
    assert!(shaped_num.used_fast_path);

    let cached_num = shaper.shape("64,231.85", &[], &ticker_style, Some(200.0));
    assert!(std::sync::Arc::ptr_eq(&shaped_num, &cached_num));

    let ell_style = TextStyle::default()
        .with_size(px(14.0))
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(1));
    let cjk = shaper.shape(
        "比特币永续合约高频撮合引擎性能测试长文本截断",
        &[],
        &ell_style,
        Some(120.0),
    );
    assert_eq!(cjk.lines.len(), 1);
    assert!(cjk.width <= 130.0);

    let mut atlas = GlyphAtlas::new(1024, 4);
    let run = &shaped_num.lines[0].runs[0];
    let first_glyph = run.glyphs[0];
    let key = GlyphKey::new(
        run.font_key,
        first_glyph.glyph_id,
        14.0,
        0,
        0.0,
        RasterMode::Grayscale,
    );
    let entry = atlas.get_or_rasterize(&run.font_data, key, 1);
    assert!(entry.is_some());
    let dirty = atlas.drain_dirty_uploads();
    assert_eq!(dirty.len(), 1);
    let uploaded_bytes = dirty[0].pixels.len();
    assert!(uploaded_bytes < 16 * 1024);
}

#[test]
fn text_buffer_utf16_and_editor_undo_redo_and_ime() {
    let mut buf = TextBuffer::from_text("Hi🔥世界");
    assert_eq!(buf.byte_to_utf16(2), 2);
    assert_eq!(buf.byte_to_utf16(6), 4);
    assert_eq!(buf.utf16_to_byte(4), 6);
    assert_eq!(buf.utf16_to_byte(5), 9);

    buf.insert(6, "!");
    assert_eq!(buf.to_string_lossless(), "Hi🔥!世界");

    let mut ed = TextEditor::new(false);
    assert!(ed.insert_text("BTC", 100));
    assert!(ed.insert_text("/USDT", 200));
    assert_eq!(ed.text(), "BTC/USDT");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");
    assert!(ed.redo());
    assert_eq!(ed.text(), "BTC/USDT");

    let mut clauses = smallvec::SmallVec::new();
    clauses.push(ImeClause {
        range: 0..6,
        kind: ImeClauseKind::Target,
    });
    assert!(ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: "nihao!".into(),
            cursor: Some(6..6),
            clauses,
            replace_range: None,
        })),
        1000,
    ));
    let (disp, spans) = ed.display_text_and_spans();
    assert_eq!(disp, "BTC/USDTnihao!");
    assert_eq!(spans.len(), 1);

    assert!(ed.handle_ime(
        ImeEvent::Commit {
            text: "你好".into(),
            replace_range: Some(4..8),
        },
        1100,
    ));
    assert_eq!(ed.text(), "BTC/你好");

    assert!(ed.handle_ime(
        ImeEvent::DeleteSurrounding {
            before_bytes: 3,
            after_bytes: 0,
        },
        1200,
    ));
    assert_eq!(ed.text(), "BTC/你");
}

#[test]
fn analytic_spring_stability_retargeting_and_reduce_motion() {
    let overdamped = SpringConfig::new(100.0, 2000.0, 1.0);
    let sp = AnalyticSpring::new(overdamped, 0.0, 100.0, 50.0);
    let mid = sp.sample(0.1);
    assert!(mid.value.is_finite() && mid.velocity.is_finite());
    assert!(mid.value > 0.0 && mid.value <= 100.5);
    assert_eq!(sp.sample(sp.settle_duration() + 0.01).value, 100.0);

    let mut tl = AnimationTimeline::new();
    let h1 = tl.start_scalar(
        None,
        PropertyKind::TranslateX,
        0.0,
        200.0,
        TransitionCurve::Spring(SpringConfig::SNAPPY),
        0.0,
    );
    tl.advance(0.05);
    let v_mid = tl.value(h1).unwrap().as_scalar();
    assert!(v_mid > 10.0 && v_mid < 210.0);

    tl.set_reduce_motion(true);
    assert!(tl.is_finished(h1));
    assert_eq!(tl.value(h1).unwrap().as_scalar(), 200.0);
    assert!(!tl.has_active());
}

#[test]
fn resource_dedupe_downsample_svg_and_chart_tessellation() {
    let mut mgr = ResourceManager::new(1024 * 1024);
    let raw_px = vec![255u8; 4 * 4 * 4];
    let img = DecodedImage::from_premul_rgba8(4, 4, Bytes::from(raw_px));
    let mip = img.downsample_2x_linear_premul().unwrap();
    assert_eq!((mip.width, mip.height), (2, 2));

    let id1 = mgr.register_decoded_image(img.clone());
    let id2 = mgr.register_decoded_image(img);
    assert_eq!(id1, id2);
    assert_eq!(mgr.state(id1), Some(ResourceState::Ready));

    let svg_bytes = Bytes::from_static(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#38bdf8"/></svg>"##,
    );
    let svg_id = mgr.load_svg_sync(svg_bytes).unwrap();
    let rast = mgr.svg_raster(svg_id, 64, 64).unwrap();
    assert_eq!((rast.width, rast.height), (64, 64));

    let mut chart = ChartContent::new();
    chart.push_bars(vec![BarInstance::candle(
        10.0,
        6.0,
        20.0,
        40.0,
        10.0,
        50.0,
        Color::hex(0x10B981),
    )]);
    chart.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(10.0)),
            LogicalPoint::new(px(50.0), px(30.0)),
            LogicalPoint::new(px(100.0), px(15.0)),
        ],
        px(2.0),
        Color::hex(0x38BDF8),
    ));
    chart.push_heatmap(HeatmapGrid::new(
        LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
        2,
        2,
        vec![Color::hex(0x10B981); 4],
    ));
    chart.push_mesh(ColoredMesh::area_strip(
        &[
            LogicalPoint::new(px(0.0), px(20.0)),
            LogicalPoint::new(px(40.0), px(10.0)),
        ],
        50.0,
        Color::rgba8(56, 189, 248, 120),
        Color::TRANSPARENT,
    ));

    let mut tess = TessellatedChart::default();
    tess.build_from_content(&chart, LogicalPoint::ZERO, ScaleFactor::new(2.0));
    assert!(!tess.is_empty());
    assert_eq!(tess.indices.len() % 3, 0);
}

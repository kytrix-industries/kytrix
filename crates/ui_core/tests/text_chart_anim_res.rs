use bytes::Bytes;
use ui_core::{
    animation::{AnalyticSpring, AnimationTimeline, PropertyKind, SpringConfig, TransitionCurve},
    chart::{BarInstance, ChartContent, ColoredMesh, HeatmapGrid, PolylineLayer, TessellatedChart},
    color::Color,
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::{LogicalPoint, LogicalRect, ScaleFactor, px},
    resources::{DecodedImage, ResourceManager, ResourceState},
    text::{
        CaretAffinity, GlyphAtlas, GlyphKey, RasterMode, TextBuffer, TextEditor, TextInputFilter,
        TextOverflow, TextShaper, TextStyle, TextWrap,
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

#[test]
fn parley_cluster_mapping_cjk_emoji_zwj_and_selection_rects() {
    let mut shaper = TextShaper::new();
    let style = TextStyle::default()
        .with_size(px(14.0))
        .with_wrap(TextWrap::NoWrap);
    let sample = "Hi三沙😀end";
    let shaped = shaper.shape(sample, &[], &style, None);
    assert_eq!(shaped.lines.len(), 1);
    assert!(!shaped.lines[0].clusters.is_empty());

    let boundaries: Vec<usize> = vec![
        0,
        1,
        2,
        2 + "三".len(),
        2 + "三沙".len(),
        2 + "三沙😀".len(),
        sample.len(),
    ];
    let mut prev_x = -1.0f32;
    for &b in &boundaries {
        let caret = shaped.caret_rect(b, CaretAffinity::Downstream);
        assert!(caret.origin.x.value() >= prev_x);
        prev_x = caret.origin.x.value();
    }

    let cjk_mid_caret = shaped.caret_rect(2 + "三".len(), CaretAffinity::Downstream);
    let hit = shaped.hit_test(LogicalPoint::new(
        px(cjk_mid_caret.origin.x.value() + 0.5),
        px(cjk_mid_caret.origin.y.value() + cjk_mid_caret.size.height.value() * 0.5),
    ));
    assert_eq!(hit.byte_index, 2 + "三".len());

    let sel_start = 2;
    let sel_end = 2 + "三沙😀".len();
    let rects = shaped.selection_rects(sel_start, sel_end);
    assert_eq!(rects.len(), 1);
    let expected_w = shaped
        .caret_rect(sel_end, CaretAffinity::Downstream)
        .origin
        .x
        .value()
        - shaped
            .caret_rect(sel_start, CaretAffinity::Downstream)
            .origin
            .x
            .value();
    assert!((rects[0].size.width.value() - expected_w).abs() < 1.5);

    let multi_style = TextStyle::default()
        .with_size(px(14.0))
        .with_wrap(TextWrap::Word);
    let multi = shaper.shape("line1\nline2\n", &[], &multi_style, Some(200.0));
    assert_eq!(multi.lines.len(), 3);
    let end_caret = multi.caret_rect("line1\nline2\n".len(), CaretAffinity::Downstream);
    let first_caret = multi.caret_rect(0, CaretAffinity::Downstream);
    assert!(end_caret.origin.y.value() > first_caret.origin.y.value());
    let multi_rects = multi.selection_rects(2, "line1\nli".len());
    assert_eq!(multi_rects.len(), 2);
}

#[test]
fn text_buffer_grapheme_navigation_and_reversed_replace_range() {
    let mut buf = TextBuffer::from_text("a三沙b");
    buf.replace_range(7, 1, "X");
    assert_eq!(buf.to_string_lossless(), "aXb");

    let zwj = TextBuffer::from_text("A👨‍👩‍👧‍👦e\u{0301}Z");
    assert_eq!(zwj.grapheme_count(), 4);
    let end = zwj.len();
    let p1 = zwj.prev_grapheme_boundary(end);
    let p2 = zwj.prev_grapheme_boundary(p1);
    let p3 = zwj.prev_grapheme_boundary(p2);
    let p4 = zwj.prev_grapheme_boundary(p3);
    assert_eq!(p4, 0);
    assert_eq!(zwj.next_grapheme_boundary(1), p2);
    assert_eq!(zwj.next_grapheme_boundary(p2), p1);

    let lines = TextBuffer::from_text("one\ntwo\nthree");
    assert_eq!(lines.line_count(), 3);
    assert_eq!(lines.line_start_byte(5), 4);
    assert_eq!(lines.line_end_byte(5), 7);
}

#[test]
fn text_editor_filters_max_chars_max_lines_and_scroll() {
    let mut num = TextEditor::new(false);
    num.set_input_filter(Some(TextInputFilter::Numeric {
        allow_decimal: true,
        allow_negative: true,
    }));
    assert!(num.insert_text("-12a.34.5-6", 10));
    assert_eq!(num.text(), "-12.3456");

    let mut capped = TextEditor::new(false);
    capped.set_max_chars(Some(4));
    capped.set_placeholder("type...", Color::hex(0x888888));
    assert!(capped.should_show_placeholder());
    assert!(capped.insert_text("a😀三👨‍👩‍👧‍👦extra", 20));
    assert_eq!(capped.text(), "a😀三👨‍👩‍👧‍👦");
    assert_eq!(capped.char_count(), 4);
    assert!(!capped.should_show_placeholder());
    assert!(capped.backspace(false, 30));
    assert_eq!(capped.text(), "a😀三");
    assert_eq!(capped.char_count(), 3);
    assert!(capped.clear(40));
    assert!(capped.should_show_placeholder());

    let mut multi = TextEditor::new(true);
    multi.set_max_lines(Some(2));
    assert!(multi.insert_text("row1\nrow2\nrow3", 50));
    assert_eq!(multi.text(), "row1\nrow2");
    assert_eq!(multi.buffer().line_count(), 2);

    multi.select_all();
    let cut = multi.cut_selection(60);
    assert_eq!(cut.as_deref(), Some("row1\nrow2"));
    assert_eq!(multi.text(), "");
    assert!(multi.set_text_undoable("restored", 70));
    assert_eq!(multi.text(), "restored");
    assert!(multi.undo());
    assert_eq!(multi.text(), "");
}

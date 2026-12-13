use bytes::Bytes;
use ui::{
    animation::{AnalyticSpring, AnimationTimeline, PropertyKind, SpringConfig, TransitionCurve},
    chart::{BarInstance, ChartContent, ColoredMesh, PolylineLayer, TessellatedChart},
    color::Color,
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit, KeyCode, Modifiers},
    math::{LogicalPoint, ScaleFactor, px},
    resources::{DecodedImage, ResourceManager},
    text::{
        atlas::{GlyphAtlas, GlyphKey},
        edit::{TextBuffer, TextEditor},
        shaper::{
            CaretAffinity, TextAlign, TextOverflow, TextShaper, TextSpan, TextStyle, TextWrap,
        },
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
    let key = GlyphKey::new(run.font_key, first_glyph.glyph_id, 14.0, 0, 0.0);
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
    assert_eq!(buf.as_str(), "Hi🔥!世界");

    let mut ed = TextEditor::new();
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
    let (mv, mvel) = sp.sample(0.1);
    assert!(mv.is_finite() && mvel.is_finite());
    assert!(mv > 0.0 && mv <= 100.5);
    assert_eq!(sp.sample(sp.settle_duration() + 0.01).0, 100.0);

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
    let img = DecodedImage::from_linear_premul_srgba8(4, 4, Bytes::from(raw_px));
    let id1 = mgr.register_decoded_image(img.clone());
    let id2 = mgr.register_decoded_image(img);
    assert_eq!(id1, id2);
    assert!(mgr.image(id1).is_some());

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
    chart.push_mesh(ColoredMesh::area_strip(
        &[
            LogicalPoint::new(px(0.0), px(20.0)),
            LogicalPoint::new(px(40.0), px(10.0)),
        ],
        50.0,
        Color::rgba8(56, 189, 248, 120),
        Color::TRANSPARENT,
    ));
    chart.push_mesh(ColoredMesh::default());
    chart.push_mesh(ColoredMesh {
        vertices: vec![
            ui::chart::ColoredVertex::new(0.0, 0.0, Color::WHITE),
            ui::chart::ColoredVertex::new(10.0, 0.0, Color::WHITE),
            ui::chart::ColoredVertex::new(10.0, 10.0, Color::WHITE),
        ],
        indices: vec![0, 1, 2, 0, 1, 99],
    });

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
    assert_eq!(hit.0, 2 + "三".len());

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

    let wrapped = shaper.shape("hello world again here", &[], &multi_style, Some(50.0));
    assert!(wrapped.lines.len() >= 2);
    let _ = wrapped.caret_rect(wrapped.lines[0].byte_end, CaretAffinity::Upstream);
    let crlf = shaper.shape("a\r\nb", &[], &multi_style, None);
    assert!(crlf.selection_rects(1, 2).is_empty());
    let nowrap_center = TextStyle::default()
        .with_wrap(TextWrap::NoWrap)
        .with_align(TextAlign::Center);
    let nc = shaper.shape("line1\nline2", &[], &nowrap_center, Some(200.0));
    assert!(nc.lines[0].x_offset > 0.0);
}

#[test]
fn text_buffer_grapheme_navigation_and_reversed_replace_range() {
    let mut buf = TextBuffer::from_text("a三沙b");
    buf.replace_range(7, 1, "X");
    assert_eq!(buf.as_str(), "aXb");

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
}

#[test]
fn text_editor_placeholder_cut_undo_and_sanitization() {
    let mut ed = TextEditor::new();
    ed.set_placeholder("type...", Color::hex(0x888888));
    assert!(ed.should_show_placeholder());
    assert!(ed.insert_text("a😀三👨‍👩‍👧‍👦", 20));
    assert_eq!(ed.char_count(), 4);
    assert!(!ed.should_show_placeholder());
    assert!(ed.backspace(false, 30));
    assert_eq!(ed.text(), "a😀三");
    assert_eq!(ed.char_count(), 3);
    assert!(ed.clear(40));
    assert!(ed.should_show_placeholder());

    assert!(ed.insert_text("row1\nrow2", 50));
    assert_eq!(ed.text(), "row1row2");
    ed.select_all();
    assert_eq!(ed.cut_selection(60).as_deref(), Some("row1row2"));
    assert_eq!(ed.text(), "");
    assert!(ed.set_text_undoable("restored", 70));
    assert_eq!(ed.text(), "restored");
    assert!(ed.undo());
    assert_eq!(ed.text(), "");

    let mut clip = String::new();
    let cmd = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    ed.set_text("hello world test");
    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: "ni".into(),
            cursor: None,
            clauses: smallvec::SmallVec::new(),
            replace_range: None,
        })),
        100,
    );
    assert!(
        ed.handle_key_event(
            KeyCode::Escape,
            Modifiers::empty(),
            None,
            None,
            &mut clip,
            110
        )
        .0
    );
    ed.handle_key_event(
        KeyCode::Home,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        120,
    );
    ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::CTRL,
        None,
        None,
        &mut clip,
        130,
    );
    ed.handle_key_event(KeyCode::End, Modifiers::empty(), None, None, &mut clip, 140);
    ed.handle_key_event(KeyCode::KeyX, cmd, None, None, &mut clip, 150);
    ed.select_all();
    assert!(
        ed.handle_key_event(KeyCode::KeyX, cmd, None, None, &mut clip, 160)
            .1
    );
    assert!(
        ed.handle_key_event(KeyCode::KeyZ, cmd, None, None, &mut clip, 170)
            .1
    );
    assert!(
        ed.handle_key_event(
            KeyCode::KeyZ,
            cmd | Modifiers::SHIFT,
            None,
            None,
            &mut clip,
            180
        )
        .1
    );
    ed.handle_key_event(KeyCode::KeyZ, cmd, None, None, &mut clip, 190);
    assert!(
        ed.handle_key_event(KeyCode::KeyY, cmd, None, None, &mut clip, 200)
            .1
    );
    let mut empty_clip = String::new();
    assert!(
        !ed.handle_key_event(KeyCode::KeyV, cmd, None, None, &mut empty_clip, 210)
            .1
    );
    let big = "a".repeat(400_000);
    for i in 0..4u64 {
        ed.set_text_undoable(&format!("{big}{i}"), 1000 + i * 5000);
    }
    for i in 0..270u64 {
        ed.set_text_undoable(&format!("k{i}"), 50_000 + i * 5000);
    }
    let mut single_huge = TextEditor::new();
    assert!(single_huge.set_text_undoable(&"z".repeat(4_500_000), 1000));
    assert!(single_huge.set_text_undoable("next", 6000));
}

#[test]
fn fast_shaper_handles_color_only_spans_and_falls_back_on_weight_spans() {
    let mut shaper = TextShaper::new();
    let style = TextStyle::default()
        .with_size(px(12.0))
        .with_color(Color::WHITE)
        .with_tabular_nums(true)
        .with_align(TextAlign::End);
    let dim = Color::hex(0x575554);
    let accent = Color::hex(0x46C98E);
    let color_spans = vec![
        TextSpan {
            start: 0,
            end: 1,
            color: None,
            font_weight: None,
            font_slant: None,
            underline: None,
        },
        TextSpan {
            start: 4,
            end: 6,
            color: Some(dim),
            font_weight: None,
            font_slant: None,
            underline: None,
        },
        TextSpan {
            start: 5,
            end: 6,
            color: Some(accent),
            font_weight: None,
            font_slant: None,
            underline: None,
        },
    ];
    let shaped = shaper.shape("8.9700", &color_spans, &style, Some(96.0));
    assert!(shaped.used_fast_path);
    assert_eq!(shaped.lines.len(), 1);
    assert_eq!(shaped.lines[0].runs.len(), 3);
    assert_eq!(shaped.lines[0].runs[0].color, Color::WHITE);
    assert_eq!(shaped.lines[0].runs[1].color, dim);
    assert_eq!(shaped.lines[0].runs[2].color, accent);

    let bold_spans = vec![TextSpan {
        start: 0,
        end: 2,
        color: Some(dim),
        font_weight: Some(700),
        font_slant: None,
        underline: None,
    }];
    let fallback = shaper.shape("8.9700", &bold_spans, &style, Some(96.0));
    assert!(!fallback.used_fast_path);
}

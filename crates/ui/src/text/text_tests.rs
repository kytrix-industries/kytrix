use std::sync::Arc;

use parley::{FontData, InlineBoxKind, PositionedInlineBox, PositionedLayoutItem, fontique::Blob};
use smallvec::SmallVec;

use crate::{
    app::App,
    color::Color,
    event::{ImeEvent, ImePreedit, KeyCode, Modifiers},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey},
        edit::{TextBuffer, TextEditor},
        shaper::{
            CaretAffinity, FastFont, FastShaperTable, TextAlign, TextShaper, TextStore, TextStyle,
            TextWrap, as_glyph_run, resolve_cap_height,
        },
    },
};

#[test]
fn atlas_eviction_pending_trim_invalid_font_and_large_glyph_paths() {
    let mut shaper = TextShaper::new();
    let para = shaper.shape(
        "Ag 😀",
        &[],
        &TextStyle::default().with_size(px(36.0)),
        None,
    );
    let run = &para.lines[0].runs[0];
    let font_data = &run.font_data;
    let gid = run.glyphs[0].glyph_id;
    let space_gid = run.glyphs[2].glyph_id;

    let mut atlas = GlyphAtlas::new(256, 2);
    atlas.begin_frame(1, 0);
    let bad_font = FontData::new(Blob::new(Arc::new(Vec::<u8>::new())), 0);
    let bad_key = GlyphKey::new((999_999, 0), 1, 14.0, 0, 0.0);
    assert!(atlas.get_or_rasterize(&bad_font, bad_key, 0).is_none());

    let missing_glyph_key = GlyphKey::new(run.font_key, u16::MAX, 16.0, 0, 0.0);
    assert!(
        atlas
            .get_or_rasterize(font_data, missing_glyph_key, 0)
            .is_none()
    );
    assert!(
        atlas
            .get_or_rasterize(font_data, missing_glyph_key, 0)
            .is_none()
    );

    let space_key = GlyphKey::new(run.font_key, space_gid, 14.0, 0, 0.0);
    assert!(atlas.get_or_rasterize(font_data, space_key, 0).is_none());

    let small_skew_key = GlyphKey::new(run.font_key, gid, 14.0, 1, 12.0);
    assert!(
        atlas
            .get_or_rasterize(font_data, small_skew_key, 0)
            .is_some()
    );

    let large_key = GlyphKey::new(run.font_key, gid, 36.0, 0, 0.0);
    let e1 = atlas
        .get_or_rasterize(font_data, large_key, 0)
        .expect("36px glyph");
    assert_eq!(e1.page, 0);
    assert!(atlas.total_upload_bytes() > 0);
    let e2 = atlas
        .get_or_rasterize(font_data, large_key, 0)
        .expect("cached");
    assert_eq!(e1.x, e2.x);

    for r in &para.lines[0].runs {
        for g in &r.glyphs {
            let k = GlyphKey::new(r.font_key, g.glyph_id, 24.0, 0, 0.0);
            let _ = atlas.get_or_rasterize(&r.font_data, k, 0);
        }
    }

    let drained = atlas.drain_dirty_uploads();
    assert!(!drained.is_empty());
    assert!(atlas.dirty_since(0).is_none());

    let mut tiny = GlyphAtlas::new(256, 2);
    let oversized_key = GlyphKey::new(run.font_key, gid, 420.0, 0, 0.0);
    assert!(tiny.get_or_rasterize(font_data, oversized_key, 0).is_none());
    assert!(
        tiny.alloc_upload_for_test(AtlasKind::Mask, 300, 300)
            .is_none()
    );

    let mut evict = GlyphAtlas::new(256, 2);
    evict.begin_frame(1, 0);
    assert!(
        evict
            .get_or_rasterize(font_data, small_skew_key, 0)
            .is_some()
    );
    assert!(
        evict
            .get_or_rasterize(font_data, missing_glyph_key, 0)
            .is_none()
    );
    assert!(
        evict
            .alloc_upload_for_test(AtlasKind::Mask, 200, 200)
            .is_some()
    );
    evict.begin_frame(2, 0);
    assert!(
        evict
            .alloc_upload_for_test(AtlasKind::Mask, 200, 200)
            .is_some()
    );
    let g_p1 = GlyphKey::new(run.font_key, run.glyphs[1].glyph_id, 14.0, 0, 0.0);
    assert!(evict.get_or_rasterize(font_data, g_p1, 0).is_some());
    evict.begin_frame(3, 0);
    assert!(
        evict
            .alloc_upload_for_test(AtlasKind::Mask, 200, 200)
            .is_some()
    );
    evict.begin_frame(4, 0);
    assert!(
        evict
            .alloc_upload_for_test(AtlasKind::Color, 200, 200)
            .is_some()
    );

    let mut ring = GlyphAtlas::new(512, 4);
    for _ in 0..530 {
        let _ = ring.alloc_upload_for_test(AtlasKind::Mask, 4, 4);
    }
    assert!(ring.dirty_since(0).is_none());
    assert!(ring.dirty_since(ring.current_seq()).is_some());
}

#[test]
fn editor_history_cap_keys_ime_scroll_and_word_selection_paths() {
    assert_eq!(TextBuffer::from_text("abc"), TextBuffer::from_text("abc"));
    let mut ed = TextEditor::default();
    let mut clip = String::new();
    let mut shaper = TextShaper::new();

    assert!(!ed.clear(1));
    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: "ni".into(),
            cursor: None,
            clauses: SmallVec::new(),
            replace_range: None,
        })),
        2,
    );
    assert!(ed.clear(3));
    assert!(!ed.set_text_undoable("", 4));

    ed.set_text("hello world test");
    assert!(!ed.set_text_undoable("hello world test", 5));
    let lay = shaper.shape(&ed.text(), &[], &TextStyle::default(), Some(40.0));
    ed.scroll_offset = LogicalPoint::new(px(f32::NAN), px(0.0));
    ed.scroll_pending = true;
    ed.ensure_caret_visible(LogicalSize::new(px(f32::NAN), px(20.0)), &lay);
    ed.scroll_offset = LogicalPoint::new(px(80.0), px(0.0));
    ed.move_home(false);
    ed.scroll_pending = true;
    ed.ensure_caret_visible(LogicalSize::new(px(40.0), px(20.0)), &lay);
    ed.ensure_caret_visible(LogicalSize::new(px(40.0), px(20.0)), &lay);

    ed.set_selection(5, 5, CaretAffinity::Downstream);
    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: "中文".into(),
            cursor: None,
            clauses: SmallVec::new(),
            replace_range: None,
        })),
        10,
    );
    assert_eq!(ed.display_byte_to_buffer_byte(2), 2);
    assert_eq!(ed.display_byte_to_buffer_byte(7), 5);
    assert_eq!(ed.display_byte_to_buffer_byte(100), ed.text().len());
    let (h, _) = ed.handle_key_event(
        KeyCode::Escape,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        11,
    );
    assert!(h);
    assert!(!ed.ime.is_composing());

    ed.handle_key_event(KeyCode::Home, Modifiers::empty(), None, None, &mut clip, 12);
    ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::CTRL,
        None,
        None,
        &mut clip,
        13,
    );
    ed.handle_key_event(KeyCode::End, Modifiers::empty(), None, None, &mut clip, 14);
    ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::SHIFT,
        None,
        None,
        &mut clip,
        15,
    );
    let rects = ed.selection_rects(&lay);
    assert!(!rects.is_empty());
    ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        16,
    );
    ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::SHIFT,
        None,
        None,
        &mut clip,
        17,
    );
    ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        18,
    );

    let cmd = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CTRL
    };
    ed.handle_key_event(KeyCode::KeyX, cmd, None, None, &mut clip, 19);
    ed.select_word_at(LogicalPoint::new(px(4.0), px(6.0)), &lay);
    let (_, cut_mut) = ed.handle_key_event(KeyCode::KeyX, cmd, None, None, &mut clip, 20);
    assert!(cut_mut);
    assert!(!clip.is_empty());
    let (_, undo_mut) = ed.handle_key_event(KeyCode::KeyZ, cmd, None, None, &mut clip, 21);
    assert!(undo_mut);
    let (_, redo_mut) = ed.handle_key_event(
        KeyCode::KeyZ,
        cmd | Modifiers::SHIFT,
        None,
        None,
        &mut clip,
        22,
    );
    assert!(redo_mut);
    ed.handle_key_event(KeyCode::KeyZ, cmd, None, None, &mut clip, 23);
    let (_, y_redo) = ed.handle_key_event(KeyCode::KeyY, cmd, None, None, &mut clip, 24);
    assert!(y_redo);

    let mut empty_clip = String::new();
    let (_, paste_empty) = ed.handle_key_event(KeyCode::KeyV, cmd, None, None, &mut empty_clip, 25);
    assert!(!paste_empty);

    let big = "a".repeat(400_000);
    for i in 0..4u64 {
        ed.set_text_undoable(&format!("{big}{i}"), 100 + i * 5000);
    }
    for i in 0..270u64 {
        ed.set_text_undoable(&format!("v{i}"), 50_000 + i * 5000);
    }
}

#[test]
fn shaper_store_fast_cache_overflow_trailing_newline_and_font_families() {
    assert_eq!(resolve_cap_height(0.0, 1.0, 20.0), 14.0);
    assert_eq!(resolve_cap_height(10.0, 2.0, 20.0), 20.0);
    assert!(
        as_glyph_run(PositionedLayoutItem::InlineBox(PositionedInlineBox {
            id: 0,
            kind: InlineBoxKind::InFlow,
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            baseline: Some(0.0),
        }))
        .is_none()
    );
    let bad_font = FontData::new(Blob::new(Arc::new(Vec::<u8>::new())), 0);
    assert!(FastFont::from_data(bad_font.clone(), 14.0, 1.2, 0.0).is_none());
    assert!(FastShaperTable::build(bad_font, 0.0, None, 14.0, 1.2, false).is_none());

    let mut app = App::new();
    let wid = app.create_window(
        "sh",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let root = app.window(wid).unwrap().root();
    let mut store = TextStore::default();
    assert!(store.set_plain(root, "first"));
    assert!(store.get_mut(root).is_some());

    let mut shaper = TextShaper::new();
    let wrap_st = TextStyle::default().with_size(px(14.0));
    let wrapped = shaper.shape("hello world again here", &[], &wrap_st, Some(50.0));
    assert!(wrapped.lines.len() >= 2);
    let l0_end = wrapped.lines[0].byte_end;
    let _ = wrapped.caret_rect(l0_end, CaretAffinity::Upstream);
    assert!(wrapped.selection_rects(5, 5).is_empty());
    assert!(wrapped.selection_rects(0, 2).len() <= 2);
    let second_start = wrapped.lines[1].byte_start;
    let _ = wrapped.selection_rects(second_start, wrapped.lines[1].byte_end);

    let mut nowrap_end = TextStyle::default()
        .with_wrap(TextWrap::NoWrap)
        .with_align(TextAlign::End);
    nowrap_end.underline = true;
    let ne = shaper.shape("right", &[], &nowrap_end, Some(200.0));
    assert!(ne.lines[0].x_offset > 0.0);

    let mut nl_style = TextStyle::default().with_max_lines(Some(4));
    let trailing = shaper.shape("line1\n", &[], &nl_style, Some(200.0));
    assert_eq!(trailing.lines.len(), 2);
    nl_style.max_lines = Some(1);
    let capped = shaper.shape("line1\n", &[], &nl_style, Some(200.0));
    assert_eq!(capped.lines.len(), 1);

    let nan_st = TextStyle {
        font_size: px(f32::NAN),
        line_height: f32::NAN,
        letter_spacing: px(f32::NAN),
        ..Default::default()
    };
    let _ = shaper.shape("nan", &[], &nan_st, None);

    let serif_st = TextStyle {
        font_family: "serif".into(),
        ..Default::default()
    };
    let _ = shaper.shape("Serif", &[], &serif_st, None);
    let mono_st = TextStyle {
        font_family: "monospace".into(),
        ..Default::default()
    };
    let _ = shaper.shape("Mono", &[], &mono_st, None);
    let custom_st = TextStyle {
        font_family: "NonExistentCustomFont".into(),
        ..Default::default()
    };
    let _ = shaper.shape("Custom", &[], &custom_st, None);

    let space_only_ttf = build_single_char_ttf(0x0020, false);
    let cjk_only_ttf = build_single_char_ttf(0x4E2D, false);
    let color_ttf = build_single_char_ttf(0x0041, true);
    let color_font = FontData::new(Blob::new(Arc::new(color_ttf)), 0);
    let mut color_atlas = GlyphAtlas::new(256, 2);
    color_atlas.begin_frame(1, 0);
    let color_key = GlyphKey::new((777_777, 0), 1, 24.0, 0, 0.0);
    let color_entry = color_atlas
        .get_or_rasterize(&color_font, color_key, 0)
        .expect("synthetic COLR/CPAL color glyph");
    assert_eq!(color_entry.kind, AtlasKind::Color);

    let sym_font = FontData::new(Blob::new(Arc::new(space_only_ttf)), 0);
    let mut tbl_no_f1 =
        FastShaperTable::build(sym_font.clone(), 0.0, None, 14.0, 1.2, false).unwrap();
    assert!(tbl_no_f1.resolve_extra('\u{4E00}').is_none());
    let f1_font = FontData::new(Blob::new(Arc::new(cjk_only_ttf)), 0);
    let mut tbl =
        FastShaperTable::build(sym_font, 0.0, Some((f1_font, 0.0)), 14.0, 1.2, false).unwrap();
    assert!(tbl.resolve_extra('\u{4E00}').is_none());
    assert!(
        tbl.shape_line(" ", &[], Color::WHITE, 0.0, None, None, 0.0)
            .is_some()
    );
    assert!(
        tbl.shape_line(" \u{4E2D}", &[], Color::WHITE, 0.0, None, None, 0.0)
            .is_some()
    );
    assert!(
        tbl.shape_line("A", &[], Color::WHITE, 0.0, None, None, 0.0)
            .is_none()
    );
    assert!(
        tbl.shape_line("\u{4E00}", &[], Color::WHITE, 0.0, None, None, 0.0)
            .is_none()
    );
    let crlf = shaper.shape("a\r\nb", &[], &TextStyle::default(), None);
    assert!(crlf.selection_rects(1, 2).is_empty());
    let mut none_fast = TextStyle::default().with_size(px(19.5));
    none_fast.font_family = "MissingFastFamily".into();
    shaper.insert_none_fast_table(&none_fast);
    let fb = shaper.shape("abc", &[], &none_fast, None);
    assert!(!fb.used_fast_path);

    let fast_st = TextStyle::default().with_size(px(13.0));
    let _ = shaper.shape("\u{4E00}\u{4F00}\u{4E00}", &[], &fast_st, None);
    let _ = shaper.shape("\u{303F}", &[], &fast_st, None);
    let mut cjk_batch = String::new();
    for cp in 0x4E00u32..0x5E10u32 {
        if let Some(ch) = char::from_u32(cp) {
            cjk_batch.push(ch);
        }
    }
    let _ = shaper.shape(&cjk_batch, &[], &fast_st, None);

    for i in 0..132u32 {
        let st = TextStyle::default().with_size(px(10.0 + i as f32 * 0.25));
        let _ = shaper.shape("x", &[], &st, None);
    }
    for i in 0..4110u32 {
        let s = format!("k{i}");
        let _ = shaper.shape(&s, &[], &fast_st, None);
    }
}

fn build_single_char_ttf(ch: u16, with_color_square: bool) -> Vec<u8> {
    let delta = (1i32 - i32::from(ch)) as i16 as u16;
    let mut cmap = Vec::new();
    for w in [
        0u16, 1, 3, 1, 0, 12, 4, 32, 0, 4, 4, 1, 0, ch, 0xFFFF, 0, ch, 0xFFFF, delta, 1, 0, 0,
    ] {
        cmap.extend_from_slice(&w.to_be_bytes());
    }
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[10..12].copy_from_slice(&500u16.to_be_bytes());
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

    let mut hmtx = Vec::new();
    for _ in 0..2 {
        hmtx.extend_from_slice(&500u16.to_be_bytes());
        hmtx.extend_from_slice(&0i16.to_be_bytes());
    }

    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&2u16.to_be_bytes());
    maxp[6..8].copy_from_slice(&4u16.to_be_bytes());
    maxp[8..10].copy_from_slice(&1u16.to_be_bytes());

    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"cmap", cmap),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"maxp", maxp),
    ];
    if with_color_square {
        let mut glyf = Vec::new();
        for v in [1i16, 100, 100, 500, 500] {
            glyf.extend_from_slice(&v.to_be_bytes());
        }
        glyf.extend_from_slice(&3u16.to_be_bytes());
        glyf.extend_from_slice(&0u16.to_be_bytes());
        glyf.extend_from_slice(&[1u8, 1, 1, 1]);
        for x in [100i16, 400, 0, -400] {
            glyf.extend_from_slice(&x.to_be_bytes());
        }
        for y in [100i16, 0, 400, 0] {
            glyf.extend_from_slice(&y.to_be_bytes());
        }
        let mut loca = Vec::new();
        for off in [0u16, 0u16, (glyf.len() / 2) as u16] {
            loca.extend_from_slice(&off.to_be_bytes());
        }
        let mut cpal = Vec::new();
        for w in [0u16, 1, 1, 1] {
            cpal.extend_from_slice(&w.to_be_bytes());
        }
        cpal.extend_from_slice(&14u32.to_be_bytes());
        cpal.extend_from_slice(&0u16.to_be_bytes());
        cpal.extend_from_slice(&[0x20u8, 0x80, 0xFF, 0xC0]);

        let mut colr = Vec::new();
        colr.extend_from_slice(&0u16.to_be_bytes());
        colr.extend_from_slice(&1u16.to_be_bytes());
        colr.extend_from_slice(&14u32.to_be_bytes());
        colr.extend_from_slice(&20u32.to_be_bytes());
        colr.extend_from_slice(&1u16.to_be_bytes());
        for w in [1u16, 0, 1, 1, 0] {
            colr.extend_from_slice(&w.to_be_bytes());
        }
        tables.push((*b"COLR", colr));
        tables.push((*b"CPAL", cpal));
        tables.push((*b"glyf", glyf));
        tables.push((*b"loca", loca));
        tables.sort_by_key(|(tag, _)| *tag);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&64u16.to_be_bytes());
    out.extend_from_slice(&2u16.to_be_bytes());
    out.extend_from_slice(&16u16.to_be_bytes());
    let mut offset = 12 + tables.len() * 16;
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    out
}

use std::collections::{HashSet, VecDeque};

use proptest::prelude::*;
use smallvec::smallvec;
use smol_str::SmolStr;
use ui_core::{
    color::Color,
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::{LogicalPoint, LogicalSize, px},
    style::FontSlant,
    text::{
        atlas::{AtlasKind, GlyphAtlas, GlyphKey},
        edit::{TextBuffer, TextEditor, sanitize_input},
        shaper::{TextAlign, TextOverflow, TextShaper, TextSpan, TextStyle, TextWrap},
    },
};
use unicode_segmentation::UnicodeSegmentation;

const SAMPLE_PIECES: &[&str] = &[
    "",
    "a",
    "hello world",
    "三沙市",
    "👨‍👩‍👧‍👦",
    "e\u{0301}",
    "🇺🇸",
    "مرحبا",
    "a-b.c/d",
    "\r\n\t\x00\x07",
];

#[derive(Clone, Debug)]
enum BufOp {
    Insert(usize, usize),
    Delete(usize, usize),
    Replace(usize, usize, usize),
    Utf16(usize),
    Clamp(usize),
}

fn arb_buf_op() -> impl Strategy<Value = BufOp> {
    prop_oneof![
        (0usize..80, 0usize..SAMPLE_PIECES.len()).prop_map(|(i, p)| BufOp::Insert(i, p)),
        (0usize..80, 0usize..80).prop_map(|(a, b)| BufOp::Delete(a, b)),
        (0usize..80, 0usize..80, 0usize..SAMPLE_PIECES.len())
            .prop_map(|(a, b, p)| BufOp::Replace(a, b, p)),
        (0usize..80).prop_map(BufOp::Utf16),
        (0usize..80).prop_map(BufOp::Clamp),
    ]
}

fn floor_char(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[derive(Clone, Debug)]
enum EditOp {
    Insert(usize, u64),
    Backspace(bool, u64),
    SetSel(usize, usize),
    SelectAll,
    Cut(u64),
    BreakHistory,
    Undo,
    Redo,
    Preedit(usize, u64),
    Commit(usize, u64),
    Cancel,
}

fn arb_edit_op() -> impl Strategy<Value = EditOp> {
    prop_oneof![
        3 => (0usize..SAMPLE_PIECES.len(), 0u64..3000).prop_map(|(p, t)| EditOp::Insert(p, t)),
        2 => (any::<bool>(), 0u64..3000).prop_map(|(w, t)| EditOp::Backspace(w, t)),
        2 => (0usize..64, 0usize..64).prop_map(|(a, b)| EditOp::SetSel(a, b)),
        1 => Just(EditOp::SelectAll),
        1 => (0u64..3000).prop_map(EditOp::Cut),
        1 => Just(EditOp::BreakHistory),
        2 => Just(EditOp::Undo),
        2 => Just(EditOp::Redo),
        2 => (0usize..SAMPLE_PIECES.len(), 0u64..3000).prop_map(|(p, t)| EditOp::Preedit(p, t)),
        2 => (0usize..SAMPLE_PIECES.len(), 0u64..3000).prop_map(|(p, t)| EditOp::Commit(p, t)),
        1 => Just(EditOp::Cancel),
    ]
}

#[test]
fn bounded_model_check_ime_state_machine_bfs() {
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct AbsState {
        has_text: bool,
        has_sel: bool,
        ime_active: bool,
        composing: bool,
    }
    let abstract_of = |ed: &TextEditor| AbsState {
        has_text: !ed.buffer.is_empty(),
        has_sel: !ed.selection.is_collapsed(),
        ime_active: ed.ime.active,
        composing: ed.ime.is_composing(),
    };
    let check_inv = |ed: &TextEditor| {
        let s = ed.buffer.as_str();
        assert!(ed.selection.anchor <= s.len() && s.is_char_boundary(ed.selection.anchor));
        assert!(ed.selection.focus <= s.len() && s.is_char_boundary(ed.selection.focus));
        let (disp, spans) = ed.display_text_and_spans();
        for sp in &spans {
            assert!(sp.start <= sp.end && sp.end <= disp.len());
            assert!(disp.is_char_boundary(sp.start) && disp.is_char_boundary(sp.end));
        }
        let cb = ed.effective_caret_byte();
        assert!(cb <= disp.len() && disp.is_char_boundary(cb));
        let mb = ed.display_byte_to_buffer_byte(cb);
        assert!(mb <= s.len() && s.is_char_boundary(mb));
    };

    let init = TextEditor::with_text("ab三");
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(abstract_of(&init));
    queue.push_back((init.text(), init.selection, init.ime));

    let mut transitions = 0usize;
    while let Some((txt, sel, ime)) = queue.pop_front() {
        for act in 0..9u8 {
            let mut ed = TextEditor::with_text(&txt);
            ed.selection = sel;
            ed.ime = ime.clone();
            let before = ed.text();
            match act {
                0 => {
                    ed.handle_ime(ImeEvent::Enabled, 100);
                }
                1 => {
                    ed.handle_ime(ImeEvent::Disabled, 200);
                    assert!(!ed.ime.is_composing());
                }
                2 => {
                    ed.handle_ime(
                        ImeEvent::Preedit(Box::new(ImePreedit {
                            text: SmolStr::new_static("ni你"),
                            cursor: Some(1..5),
                            clauses: smallvec![ImeClause {
                                range: 1..4,
                                kind: ImeClauseKind::Target
                            }],
                            replace_range: None,
                        })),
                        300,
                    );
                }
                3 => {
                    ed.handle_ime(
                        ImeEvent::Preedit(Box::new(ImePreedit {
                            text: SmolStr::new_static(""),
                            cursor: None,
                            clauses: smallvec![],
                            replace_range: None,
                        })),
                        400,
                    );
                    assert!(!ed.ime.is_composing());
                }
                4 => {
                    ed.handle_ime(
                        ImeEvent::Commit {
                            text: SmolStr::new_static("沙"),
                            replace_range: None,
                        },
                        500,
                    );
                    assert!(!ed.ime.is_composing());
                }
                5 => {
                    ed.handle_ime(ImeEvent::Cancel, 600);
                    assert!(!ed.ime.is_composing());
                    assert_eq!(ed.text(), before);
                }
                6 => {
                    ed.select_all();
                }
                7 => {
                    ed.backspace(false, 700);
                }
                _ => {
                    ed.handle_ime(
                        ImeEvent::DeleteSurrounding {
                            before_bytes: 2,
                            after_bytes: 2,
                        },
                        800,
                    );
                }
            }
            check_inv(&ed);
            transitions += 1;
            let st = abstract_of(&ed);
            if visited.insert(st) {
                queue.push_back((ed.text(), ed.selection, ed.ime));
            }
        }
    }
    assert!(visited.len() >= 10 && transitions >= 90);

    let mut ed = TextEditor::with_text("hello world");
    ed.set_selection(0, 5, ui_core::text::shaper::CaretAffinity::Downstream);
    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: SmolStr::new_static("ni"),
            cursor: Some(2..2),
            clauses: smallvec![],
            replace_range: None,
        })),
        1000,
    );
    ed.handle_ime(ImeEvent::Cancel, 1050);
    assert!(ed.undo());
    assert_eq!(ed.text(), "hello world");

    ed.set_text("fresh");
    assert!(!ed.undo());
    assert_eq!(ed.text(), "fresh");
}

#[test]
fn shaper_ellipsis_breakword_cache_rtl_and_atlas_multi_window_invariants() {
    let mut shaper = TextShaper::new();

    let st_bw = TextStyle::default()
        .with_size(px(14.0))
        .with_wrap(TextWrap::Anywhere);
    let cjk_punct = "。".repeat(40);
    let p_bw = shaper.shape(&cjk_punct, &[], &st_bw, Some(80.0));
    assert!(p_bw.lines.len() >= 2);
    for l in &p_bw.lines {
        assert!(l.width <= 96.0);
    }

    let st_el = TextStyle::default()
        .with_size(px(14.0))
        .with_wrap(TextWrap::Word)
        .with_overflow(TextOverflow::Ellipsis)
        .with_max_lines(Some(2));
    let p_short = shaper.shape("first\nshort\nthird", &[], &st_el, Some(160.0));
    assert_eq!(p_short.lines.len(), 2);
    let last_glyphs: usize = p_short.lines[1].runs.iter().map(|r| r.glyphs.len()).sum();
    assert!(last_glyphs >= 5);

    let st_c1 = TextStyle::default().with_color(Color::WHITE);
    let st_c2 = TextStyle::default().with_color(Color::hex(0xFF0000));
    let mut st_ul = st_c1.clone();
    st_ul.underline = true;
    let mut st_tnum = st_c1.clone();
    st_tnum.tabular_nums = true;
    let p1 = shaper.shape("1234567890", &[], &st_c1, None);
    let p2 = shaper.shape("1234567890", &[], &st_c2, None);
    let p3 = shaper.shape("1234567890", &[], &st_ul, None);
    let p4 = shaper.shape("1234567890", &[], &st_tnum, None);
    assert_ne!(p1.lines[0].runs[0].color, p2.lines[0].runs[0].color);
    assert!(p3.lines[0].runs[0].underline && !p1.lines[0].runs[0].underline);
    let advs: Vec<f32> = p4.lines[0].runs[0]
        .glyphs
        .iter()
        .map(|g| g.advance)
        .collect();
    assert!(advs.windows(2).all(|w| (w[0] - w[1]).abs() < 1e-4));

    let rtl = "مرحبا";
    let p_rtl = shaper.shape(rtl, &[], &st_c1, None);
    let c0 = p_rtl.caret_rect(0, ui_core::text::shaper::CaretAffinity::Downstream);
    let c_end = p_rtl.caret_rect(rtl.len(), ui_core::text::shaper::CaretAffinity::Upstream);
    assert!(c0.origin.x.0 >= c_end.origin.x.0 - 1.0);
    for (x, y) in [(f32::NAN, 0.0), (f32::INFINITY, -100.0), (-50.0, 999.0)] {
        let (b, _) = p_rtl.hit_test(LogicalPoint::new(px(x), px(y)));
        assert!(b <= rtl.len() && rtl.is_char_boundary(b));
    }

    let mut ed = TextEditor::with_text(&"X".repeat(60));
    let wide = shaper.shape(
        &ed.text(),
        &[],
        &TextStyle::default().with_wrap(TextWrap::NoWrap),
        None,
    );
    ed.ensure_caret_visible(LogicalSize::new(px(80.0), px(24.0)), &wide);
    let cr = ed.caret_rect(&wide);
    assert!(cr.origin.x.0 >= ed.scroll_offset.x.0 - 1.0);
    assert!(cr.origin.x.0 <= ed.scroll_offset.x.0 + 82.0);

    let p_reg = shaper.shape("A", &[], &TextStyle::default().with_weight(400), None);
    let p_bold = shaper.shape("A", &[], &TextStyle::default().with_weight(700), None);
    let r_reg = &p_reg.lines[0].runs[0];
    let r_bold = &p_bold.lines[0].runs[0];
    let mut a1 = GlyphAtlas::new(256, 2);
    let k_reg = GlyphKey::new(r_reg.font_key, r_reg.glyphs[0].glyph_id, 16.0, 0, 0.0);
    let k_bold = GlyphKey::new(r_bold.font_key, r_bold.glyphs[0].glyph_id, 16.0, 0, 12.0);
    let e1 = a1.get_or_rasterize(&r_reg.font_data, k_reg, 0).unwrap();
    let snap1 = a1.page_info(e1.page).unwrap().3;
    let mut a2 = GlyphAtlas::new(256, 2);
    let _ = a2.get_or_rasterize(&r_bold.font_data, k_bold, 0);
    let e2 = a2.get_or_rasterize(&r_reg.font_data, k_reg, 0).unwrap();
    assert_eq!(
        (e1.width, e1.height, e1.bearing_x, e1.bearing_y),
        (e2.width, e2.height, e2.bearing_x, e2.bearing_y)
    );
    assert!(snap1 > 0);

    let mut atlas = GlyphAtlas::new(256, 2);
    let seq0 = atlas.current_seq();
    let _ = atlas.get_or_rasterize(&r_reg.font_data, k_reg, 0);
    let w1_rects = atlas.dirty_since(seq0).unwrap().len();
    let seq1 = atlas.current_seq();
    assert!(w1_rects >= 1);
    let w2_rects = atlas.dirty_since(seq0).unwrap().len();
    assert_eq!(w1_rects, w2_rects);
    assert_eq!(atlas.dirty_since(seq1).unwrap().len(), 0);
    let k_nan = GlyphKey::new(r_reg.font_key, 1, f32::NAN, 99, f32::INFINITY);
    assert!(k_nan.subpx_x < 4 && k_nan.size_q >= 4);
    assert_eq!(AtlasKind::Mask, AtlasKind::Mask);
}

proptest! {
    #[test]
    fn prop_text_buffer_differential_oracle(ops in prop::collection::vec(arb_buf_op(), 1..80)) {
        let mut buf = TextBuffer::default();
        let mut oracle = String::new();
        for op in ops {
            match op {
                BufOp::Insert(i, pi) => {
                    let s = SAMPLE_PIECES[pi];
                    let bpos = buf.insert(i, s);
                    let opos = floor_char(&oracle, i);
                    oracle.insert_str(opos, s);
                    prop_assert_eq!(bpos, opos + s.len());
                }
                BufOp::Delete(a, b) => {
                    let brem = buf.delete_range(a, b);
                    let (lo, hi) = (floor_char(&oracle, a.min(b)), floor_char(&oracle, a.max(b)));
                    let orem: String = oracle.drain(lo..hi).collect();
                    prop_assert_eq!(brem, orem);
                }
                BufOp::Replace(a, b, pi) => {
                    let s = SAMPLE_PIECES[pi];
                    let (brem, bend) = buf.replace_range(a, b, s);
                    let (lo, hi) = (floor_char(&oracle, a.min(b)), floor_char(&oracle, a.max(b)));
                    let orem: String = oracle.drain(lo..hi).collect();
                    oracle.insert_str(lo, s);
                    prop_assert_eq!(brem, orem);
                    prop_assert_eq!(bend, lo + s.len());
                }
                BufOp::Utf16(i) => {
                    let pos = floor_char(&oracle, i);
                    let u16_oracle = oracle[..pos].encode_utf16().count();
                    prop_assert_eq!(buf.byte_to_utf16(i), u16_oracle);
                    let back = buf.utf16_to_byte(u16_oracle);
                    prop_assert!(back <= oracle.len() && oracle.is_char_boundary(back));
                    prop_assert_eq!(back, pos);
                }
                BufOp::Clamp(i) => {
                    let g = buf.clamp_grapheme_boundary(i);
                    let p = buf.prev_grapheme_boundary(i);
                    let n = buf.next_grapheme_boundary(i);
                    let pw = buf.prev_word_boundary(i);
                    let nw = buf.next_word_boundary(i);
                    for b in [g, p, n, pw, nw] {
                        prop_assert!(b <= oracle.len() && oracle.is_char_boundary(b));
                    }
                    prop_assert!(p <= g && g <= n);
                }
            }
            prop_assert_eq!(buf.as_str(), oracle.as_str());
            prop_assert_eq!(buf.grapheme_count(), oracle.graphemes(true).count());
        }
    }

    #[test]
    fn prop_text_editor_undo_redo_and_sanitize(
        ops in prop::collection::vec(arb_edit_op(), 1..60),
        raw in "\\PC{0,40}",
    ) {
        let clean = sanitize_input(&raw);
        prop_assert!(clean.chars().all(|c| !c.is_control()));

        let mut ed = TextEditor::new();
        for op in ops {
            match op {
                EditOp::Insert(pi, ts) => {
                    ed.insert_text(SAMPLE_PIECES[pi], ts);
                }
                EditOp::Backspace(word, ts) => {
                    ed.backspace(word, ts);
                }
                EditOp::SetSel(a, b) => {
                    ed.set_selection(a, b, ui_core::text::shaper::CaretAffinity::Downstream);
                }
                EditOp::SelectAll => ed.select_all(),
                EditOp::Cut(ts) => {
                    let _ = ed.cut_selection(ts);
                }
                EditOp::BreakHistory => ed.break_history_coalescing(),
                EditOp::Undo => {
                    ed.undo();
                }
                EditOp::Redo => {
                    ed.redo();
                }
                EditOp::Preedit(pi, ts) => {
                    ed.handle_ime(
                        ImeEvent::Preedit(Box::new(ImePreedit {
                            text: SmolStr::from(SAMPLE_PIECES[pi]),
                            cursor: Some(0..SAMPLE_PIECES[pi].len()),
                            clauses: smallvec![],
                            replace_range: None,
                        })),
                        ts,
                    );
                }
                EditOp::Commit(pi, ts) => {
                    ed.handle_ime(
                        ImeEvent::Commit {
                            text: SmolStr::from(SAMPLE_PIECES[pi]),
                            replace_range: None,
                        },
                        ts,
                    );
                }
                EditOp::Cancel => {
                    ed.handle_ime(ImeEvent::Cancel, 0);
                }
            }
            let s = ed.buffer.as_str();
            prop_assert!(ed.selection.anchor <= s.len() && s.is_char_boundary(ed.selection.anchor));
            prop_assert!(ed.selection.focus <= s.len() && s.is_char_boundary(ed.selection.focus));
        }

        let final_text = ed.text();
        let mut steps = 0usize;
        while ed.undo() {
            steps += 1;
            prop_assert!(steps <= 300);
        }
        let base_text = ed.text();
        for _ in 0..steps {
            prop_assert!(ed.redo());
        }
        prop_assert_eq!(ed.text(), final_text);
        let mut extra_redos = 0usize;
        while ed.redo() {
            extra_redos += 1;
            prop_assert!(extra_redos <= 300);
        }
        let tip_text = ed.text();
        let mut total_undos = 0usize;
        while ed.undo() {
            total_undos += 1;
            prop_assert!(total_undos <= 300);
        }
        prop_assert_eq!(total_undos, steps + extra_redos);
        prop_assert_eq!(ed.text(), base_text);
        let mut total_redos = 0usize;
        while ed.redo() {
            total_redos += 1;
            prop_assert!(total_redos <= 300);
        }
        prop_assert_eq!(total_redos, total_undos);
        prop_assert_eq!(ed.text(), tip_text);
    }

    #[test]
    fn prop_shaper_hit_test_and_spans_safe(
        text in prop_oneof![
            Just(String::new()),
            "[a-zA-Z0-9 三沙😀مرحبا\\n]{1,32}",
        ],
        s0 in 0usize..40,
        s1 in 0usize..40,
        hx in prop_oneof![-100.0f32..500.0f32, Just(f32::NAN), Just(f32::INFINITY)],
        hy in prop_oneof![-50.0f32..200.0f32, Just(f32::NAN), Just(f32::NEG_INFINITY)],
        align_i in 0usize..3usize,
    ) {
        let mut shaper = TextShaper::new();
        let st = TextStyle::default()
            .with_align([TextAlign::Start, TextAlign::Center, TextAlign::End][align_i]);
        let spans = [TextSpan {
            start: s0,
            end: s1,
            color: Some(Color::hex(0x60A5FA)),
            font_weight: Some(600),
            font_slant: Some(FontSlant::Italic),
            underline: Some(true),
        }];
        let p = shaper.shape(&text, &spans, &st, Some(120.0));
        prop_assert!(p.width.is_finite() && p.width >= 0.0);
        prop_assert!(p.height.is_finite() && p.height >= 0.0);
        let (bi, _) = p.hit_test(LogicalPoint::new(px(hx), px(hy)));
        prop_assert!(bi <= text.len() && text.is_char_boundary(bi));
    }
}

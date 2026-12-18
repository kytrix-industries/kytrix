use std::{cell::Cell, rc::Rc};

use ui::{
    color::Color,
    controls::{
        input::{NumberInput, SearchInput, SecretInput, TextInput},
        markdown::MarkdownView,
    },
    event::{
        ImeClause, ImeClauseKind, ImeEvent, ImePreedit, InputKind, KeyCode, KeyState, Modifiers,
        PointerButton,
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, icon::IconName, surface::CanvasRoot},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    text::{
        atlas::GlyphAtlas,
        edit::{TextBuffer, TextEditor},
        shaper::{CaretAffinity, TextShaper, TextSpan, TextStyle, TextWrap},
    },
    theme::{ControlSize, Theme},
    tree::FocusPolicy,
};

#[test]
fn text_shaper_fast_digits_cjk_emoji_spans_and_atlas() {
    let mut shaper = TextShaper::new();
    let style = TextStyle::default();

    let d1 = shaper.shape("98,432.50", &[], &style, None);
    let d2 = shaper.shape("98,432.50", &[], &style, None);
    assert!(std::sync::Arc::ptr_eq(&d1, &d2));

    let spans_color = [TextSpan {
        start: 0,
        end: 3,
        color: Some(Color::hex(0x2EA043)),
        font_weight: None,
        font_slant: None,
        underline: None,
    }];
    let fast_col = shaper.shape("BTC/USDT", &spans_color, &style, None);
    assert!(fast_col.used_fast_path);

    let spans_bold = [TextSpan {
        start: 0,
        end: 3,
        color: None,
        font_weight: Some(700),
        font_slant: None,
        underline: None,
    }];
    let fallback_bold = shaper.shape("BTC/USDT", &spans_bold, &style, None);
    assert!(!fallback_bold.used_fast_path);

    let zwj = "A中😀👨‍👩‍👧‍👦Z";
    let shaped_zwj = shaper.shape(zwj, &[], &style, None);
    let mut prev_x = -1.0f32;
    for (idx, _) in zwj.char_indices() {
        let cr = shaped_zwj.caret_rect(idx, CaretAffinity::Downstream);
        assert!(cr.origin.x.0 >= prev_x);
        prev_x = cr.origin.x.0;
    }
    let (hit, _) = shaped_zwj.hit_test(LogicalPoint::new(px(shaped_zwj.width * 0.5), px(4.0)));
    assert!(zwj.is_char_boundary(hit));

    let wrap_style = TextStyle {
        wrap: TextWrap::Word,
        ..style
    };
    let multiline = shaper.shape(
        "Line 1\r\nLine 2 longer line that wraps cleanly",
        &[],
        &wrap_style,
        Some(80.0),
    );
    assert!(multiline.lines.len() >= 2);

    let atlas = GlyphAtlas::new(128, 2);
    assert_eq!(atlas.page_count(), 0);
}

#[test]
fn text_buffer_and_editor_utf16_ime_undo_nav_and_cap() {
    let mut buf = TextBuffer::from_text("a😀b中 hello world");
    let full = buf.byte_to_utf16(buf.len());
    assert!(full >= 5);
    assert_eq!(buf.utf16_to_byte(full), buf.len());
    let _ = buf.grapheme_count();
    let _ = buf.next_grapheme_boundary(0);
    let _ = buf.prev_word_boundary(buf.len());
    let _ = buf.next_word_boundary(0);
    buf.replace_range(3, 1, "X");
    assert!(buf.as_str().contains('X'));
    assert!(buf.prev_grapheme_boundary(buf.len()) < buf.len());

    let mut ed = TextEditor::with_text("hello world");
    ed.select_all();
    assert_eq!(ed.selected_text(), "hello world");
    ed.insert_text("rust", 1);
    assert_eq!(ed.text(), "rust");
    assert!(ed.undo());
    assert_eq!(ed.text(), "hello world");
    assert!(ed.redo());
    assert_eq!(ed.text(), "rust");

    ed.select_all();
    assert_eq!(ed.cut_selection(2).as_deref(), Some("rust"));
    assert_eq!(ed.text(), "");
    assert!(ed.insert_text("alpha beta", 3));
    assert!(ed.backspace(true, 4));
    ed.move_home(false);
    ed.break_history_coalescing();
    let _ = ed.char_count();
    let _ = ed.display_text_and_spans();
    let _ = ed.clear(5);

    ed.handle_ime(
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: "ni".into(),
            cursor: Some(2..2),
            clauses: smallvec::smallvec![ImeClause {
                range: 0..2,
                kind: ImeClauseKind::Raw,
            }],
            replace_range: None,
        })),
        6,
    );
    assert!(ed.display_text().contains("ni"));
    ed.handle_ime(
        ImeEvent::Commit {
            text: "你".into(),
            replace_range: None,
        },
        7,
    );
    assert!(ed.text().contains('你'));

    let huge = "a".repeat(2_500_000);
    let mut ed_cap = TextEditor::with_text("base");
    assert!(ed_cap.insert_text(&huge, 1));
    assert!(ed_cap.insert_text(&huge, 10));
    assert!(ed_cap.undo());
    assert!(!ed_cap.undo());

    let mut masked = TextEditor::with_text("secret123").with_masked(true);
    assert!(masked.is_masked());
    let disp_b = masked.buffer_byte_to_display_byte(3);
    assert_eq!(masked.display_byte_to_buffer_byte(disp_b), 3);
    masked.set_masked(false);
    assert!(!masked.is_masked());
}

#[test]
fn text_input_secret_search_number_setters_events_and_markdown() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "inputs-ime",
            LogicalSize::new(px(600.0), px(640.0)),
            ScaleFactor::new(1.25),
        )
        .expect("win");
    let theme = Theme::dark();
    let num_submits = Rc::new(Cell::new(0u32));
    let (mut ti, mut si, mut srch, mut ni, disabled_ti) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );
        let ti = TextInput::new("")
            .placeholder("Enter order")
            .size(ControlSize::Xs)
            .leading_icon(IconName::Search)
            .width(px(220.0))
            .mount_with(&mut ctx, root, |_| {}, |_| {});
        let si = SecretInput::new("")
            .placeholder("API Secret")
            .size(ControlSize::Md)
            .width(px(220.0))
            .mount_with(&mut ctx, root, |_| {}, |_| {});
        let srch = SearchInput::new("")
            .placeholder("Search symbol")
            .width(px(220.0))
            .mount_with(&mut ctx, root, |_| {}, |_| {});
        let ns = Rc::clone(&num_submits);
        let ni = NumberInput::new(10.0)
            .step(2.5)
            .min(0.0)
            .max(100.0)
            .unit("USD")
            .precision(2)
            .show_stepper(true)
            .width(px(220.0))
            .mount_with(&mut ctx, root, |_| {}, move |_| ns.set(ns.get() + 1));
        let disabled_ti = TextInput::new("")
            .placeholder("Disabled")
            .disabled(true)
            .width(px(220.0))
            .mount(&mut ctx, root);
        MarkdownView::new(
            "# H1\n## H2\n\nParagraph **bold** *em* ~~del~~ `code` [link](https://example.com)\n\n- [x] Task 1\n- Item A\n  1. Nested B\n\n> quote\n\n```rust\nlet x = 1;\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n---",
        )
        .compact(false)
        .mount(&mut ctx, root);
        (ti, si, srch, ni, disabled_ti)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    assert_eq!(
        app.window(wid).expect("w").focus_policy(disabled_ti.root()),
        FocusPolicy::None
    );

    let ti_r = app
        .window(wid)
        .expect("w")
        .node_rect(ti.root())
        .expect("ti rect");
    app.click(wid, ti_r.center().x.0, ti_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("focus ti");
    app.inject_input(
        wid,
        InputKind::Ime(ImeEvent::Commit {
            text: "测试".into(),
            replace_range: None,
        }),
    );
    let _ = app.step_window(wid, 16.0).expect("ime commit");
    assert_eq!(ti.value(app.window(wid).expect("w")), "测试");

    for code in [
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Backspace,
        KeyCode::Backspace,
    ] {
        app.key_tap(wid, code, Modifiers::empty());
    }
    let _ = app.step_window(wid, 16.0).expect("nav");
    {
        let w = app.window_mut(wid).expect("w");
        let _ = (
            ti.text_node(),
            ti.disabled(),
            ti.invalid(),
            ti.loading(),
            si.text_node(),
            si.toggle_button(),
            si.is_masked(),
            si.disabled(),
            si.invalid(),
            si.loading(),
            srch.disabled(),
            srch.invalid(),
            srch.loading(),
            ni.text_node(),
            ni.disabled(),
            ni.invalid(),
            ni.loading(),
            ni.numeric_value(w),
        );
        assert!(ti.set_value(w, "123", true));
        assert!(ti.set_invalid(w, true, &theme));
        assert!(ti.set_loading(w, true, &theme));
        assert!(ti.set_loading(w, false, &theme));
        assert!(ti.set_disabled(w, true, &theme));
    }

    let si_r = app
        .window(wid)
        .expect("w")
        .node_rect(si.root())
        .expect("si rect");
    app.click(wid, si_r.origin.x.0 + 20.0, si_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("focus secret");
    app.inject_input(
        wid,
        InputKind::Ime(ImeEvent::Commit {
            text: "a🔒中é🚀b".into(),
            replace_range: None,
        }),
    );
    let _ = app.step_window(wid, 16.0).expect("secret commit");
    assert_eq!(si.value(app.window(wid).expect("w")), "a🔒中é🚀b");
    app.click(wid, si_r.right().0 - 12.0, si_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("eye toggle");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(si.set_masked(w, true, &theme));
        assert!(si.set_value(w, "xyz", false));
        assert!(si.set_invalid(w, true, &theme));
        assert!(si.set_loading(w, true, &theme));
        assert!(si.set_disabled(w, true, &theme));
    }

    let srch_r = app
        .window(wid)
        .expect("w")
        .node_rect(srch.root())
        .expect("srch rect");
    app.click(wid, srch_r.origin.x.0 + 20.0, srch_r.center().y.0);
    app.inject_input(
        wid,
        InputKind::Key {
            code: KeyCode::KeyB,
            state: KeyState::Down,
            repeat: false,
            text: Some("BTC".into()),
            modifiers: Modifiers::empty(),
        },
    );
    let _ = app.step_window(wid, 16.0).expect("search type");
    assert_eq!(srch.value(app.window(wid).expect("w")), "BTC");
    app.click(wid, srch_r.right().0 - 10.0, srch_r.center().y.0);
    let _ = app.step_window(wid, 16.0).expect("clear click");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(srch.set_value(w, "ETH", false));
        assert!(srch.set_invalid(w, true, &theme));
        assert!(srch.set_loading(w, true, &theme));
        assert!(srch.set_disabled(w, true, &theme));
    }

    let ni_r = app
        .window(wid)
        .expect("w")
        .node_rect(ni.root())
        .expect("ni rect");
    app.inject_input(
        wid,
        InputKind::PointerDown {
            position: LogicalPoint::new(px(ni_r.origin.x.0 + 20.0), ni_r.center().y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        wid,
        InputKind::PointerUp {
            position: LogicalPoint::new(px(ni_r.origin.x.0 + 20.0), ni_r.center().y),
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.key_tap(wid, KeyCode::ArrowUp, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("ni step up");
    assert_eq!(ni.value(app.window(wid).expect("w")), "12.50");
    app.key_tap(wid, KeyCode::ArrowDown, Modifiers::empty());
    app.key_tap(wid, KeyCode::Enter, Modifiers::empty());
    let _ = app.step_window(wid, 16.0).expect("ni submit");
    assert!(num_submits.get() >= 1);
    {
        let w = app.window_mut(wid).expect("w");
        let _ = ti.set_disabled(w, false, &theme);
        let _ = srch.set_loading(w, false, &theme);
        let _ = srch.set_disabled(w, false, &theme);
        let _ = si.set_loading(w, false, &theme);
        let _ = si.set_disabled(w, false, &theme);
        let _ = ni.set_loading(w, false, &theme);
        let _ = ni.set_disabled(w, false, &theme);
    }
    let _ = app.step_window(wid, 16.0).expect("re-enable step");
    {
        let w = app.window_mut(wid).expect("w");
        assert!(srch.focus(w));
        assert!(ti.focus(w));
        assert!(si.focus(w));
        assert!(ni.focus(w));
        let _ = ni.set_numeric_value(w, 55.0, false);
        assert!(ni.set_value(w, "bad", false));
        assert!(ni.set_invalid(w, true, &theme));
        assert!(ni.set_loading(w, true, &theme));
        assert!(ni.set_disabled(w, true, &theme));
        assert!(!ni.focus(w));
    }
}

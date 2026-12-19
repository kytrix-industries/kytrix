use std::{cell::Cell, rc::Rc};

use ui::{
    color::Color,
    controls::{
        button::{Button, ButtonTone},
        input::{NumberInput, SearchInput, SecretInput, TextInput},
        markdown::MarkdownView,
    },
    event::{
        ImeClause, ImeClauseKind, ImeEvent, ImePreedit, InputKind, KeyCode, KeyState, Modifiers,
        PointerButton,
    },
    headless::{HeadlessApp, HeadlessBackend, RgbaImage},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    text::{
        atlas::GlyphAtlas,
        edit::{TextBuffer, TextEditor},
        shaper::{CaretAffinity, TextShaper, TextSpan, TextStyle, TextWrap},
    },
    theme::{ControlSize, TextRole, Theme},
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

#[test]
fn fast_shaper_parley_alignment_across_scripts_and_sizes() {
    let mut shaper = TextShaper::new();
    let samples = [
        "BTC-USDT 98,432.50",
        "Settings",
        "Add Proxy",
        "外观",
        "服务器管理",
        "新增代理",
        "BTC 永续合约 +12.5%",
        "Proxy 服务器 01",
    ];
    for fs in [12.0f32, 14.0, 16.0, 18.0, 24.0] {
        for lh in [1.2f32, 1.35] {
            let mut style = TextStyle::default().with_size(px(fs));
            style.line_height = lh;
            for text in samples {
                let fast = shaper.shape(text, &[], &style, None);
                assert!(fast.used_fast_path, "fast path missed for {text}@{fs}");
                assert_eq!(fast.lines.len(), 1);
                let force_parley = [TextSpan {
                    start: 0,
                    end: text.len(),
                    color: None,
                    font_weight: Some(style.font_weight),
                    font_slant: None,
                    underline: None,
                }];
                let parley = shaper.shape(text, &force_parley, &style, None);
                assert!(!parley.used_fast_path);
                assert_eq!(parley.lines.len(), 1);
                let height_diff = (fast.height - parley.height).abs();
                let baseline_diff = (fast.lines[0].baseline - parley.lines[0].baseline).abs();
                assert!(
                    height_diff <= 0.05 && baseline_diff <= 0.05,
                    "alignment drift for {text}@{fs} (lh={lh}): height_diff={height_diff}, baseline_diff={baseline_diff}"
                );
                assert!(fast.lines[0].runs.iter().all(|r| r.opt_mid > 0.0));
            }
        }
    }
}

fn ink_bbox_center(
    img: &RgbaImage,
    x_start: u32,
    x_end: u32,
    y_start: u32,
    y_end: u32,
    bg: [u8; 4],
) -> f32 {
    let x0 = x_start.min(img.width);
    let x1 = x_end.min(img.width);
    let y0 = y_start.min(img.height);
    let y1 = y_end.min(img.height);
    let mut min_y = u32::MAX;
    let mut max_y = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = img.pixel_at(x, y);
            let d = p[0]
                .abs_diff(bg[0])
                .max(p[1].abs_diff(bg[1]))
                .max(p[2].abs_diff(bg[2]));
            if d > 24 {
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    assert!(
        min_y <= max_y,
        "no foreground ink found in ({x0}..{x1}, {y0}..{y1})"
    );
    (min_y as f32 + max_y as f32 + 1.0) * 0.5
}

#[test]
fn button_and_nav_row_optical_centering_across_dpr() {
    let button_labels = ["外观", "服务器管理", "新增代理", "BTC", "ADD"];
    let mut violations = Vec::new();
    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        for label in button_labels {
            let mut app = HeadlessApp::new(HeadlessBackend::Auto);
            let wid = app
                .create_window(
                    "optical-centering",
                    LogicalSize::new(px(360.0), px(140.0)),
                    ScaleFactor::new(dpr),
                )
                .expect("win");
            let theme = Theme::dark();
            let nav_bg = Color::hex(0x181B22);
            let (btn, nav_row, nav_icon, nav_text) = {
                let w = app.window_mut(wid).expect("w");
                let _ = w.set_locale(Some("zh-CN"));
                let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
                let root = CanvasRoot::mount(
                    &mut ctx,
                    LayoutStyle::default()
                        .column()
                        .padding(LogicalEdges::all(px(12.0)))
                        .gap(px(0.0), px(12.0)),
                );
                let btn = Button::new(label)
                    .tone(ButtonTone::Primary)
                    .size(ControlSize::Sm)
                    .leading_icon(IconName::Globe)
                    .mount(&mut ctx, root);
                let nav_row = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width(px(220.0))
                        .height(px(28.0))
                        .padding(LogicalEdges::xy(theme.spacing.sm, px(0.0)))
                        .align_center()
                        .gap(theme.spacing.sm, px(0.0)),
                    VisualStyle::default().with_background(nav_bg),
                );
                let nav_icon = Icon::new(IconName::Globe)
                    .size(px(13.0))
                    .color(Color::WHITE)
                    .mount(&mut ctx, nav_row);
                let nav_text = ctx.mount_text(
                    nav_row,
                    label,
                    TextRole::ControlLabel,
                    Color::WHITE,
                    LayoutStyle::default().flex_grow(1.0),
                );
                (btn, nav_row, nav_icon, nav_text)
            };

            let img = app.render_to_image(wid, 16.0).expect("render");
            let win = app.window(wid).expect("w");
            let btn_icon = win
                .children(btn.root())
                .into_iter()
                .find(|&c| win.image_content(c).is_some())
                .expect("button icon child");

            for (kind, row_node, icon_node, text_node) in [
                ("button_sm", btn.root(), btn_icon, btn.label_node()),
                ("nav_row", nav_row, nav_icon, nav_text),
            ] {
                let row_r = win.snapped_device_rect(row_node).expect("row rect");
                let icon_r = win.snapped_device_rect(icon_node).expect("icon rect");
                let text_r = win.snapped_device_rect(text_node).expect("text rect");
                let bg = img.pixel_at(
                    (row_r[0] + 4).max(0) as u32,
                    (row_r[1] + row_r[3] / 2).max(0) as u32,
                );
                let row_center = row_r[1] as f32 + row_r[3] as f32 * 0.5;
                let icon_ink_center = ink_bbox_center(
                    &img,
                    icon_r[0].max(0) as u32,
                    (icon_r[0] + icon_r[2]).max(0) as u32,
                    row_r[1].max(0) as u32,
                    (row_r[1] + row_r[3]).max(0) as u32,
                    bg,
                );
                let text_ink_center = ink_bbox_center(
                    &img,
                    text_r[0].saturating_sub(2).max(0) as u32,
                    (text_r[0] + text_r[2] + 2)
                        .min(row_r[0] + row_r[2] - 2)
                        .max(0) as u32,
                    row_r[1].max(0) as u32,
                    (row_r[1] + row_r[3]).max(0) as u32,
                    bg,
                );
                let icon_text_delta = (icon_ink_center - text_ink_center).abs();
                let row_text_delta = (row_center - text_ink_center).abs();
                if icon_text_delta > 0.75 || row_text_delta > 0.75 {
                    violations.push(format!(
                        "{kind} '{label}' @ {dpr}x: icon_c={icon_ink_center:.2} text_c={text_ink_center:.2} row_c={row_center:.2} |icon-text|={icon_text_delta:.2} |row-text|={row_text_delta:.2}"
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "optical centering exceeded 0.75 physical px:\n{}",
        violations.join("\n")
    );
}

#[test]
fn window_set_locale_propagation_and_dirtying() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "locale-propagation",
            LogicalSize::new(px(320.0), px(120.0)),
            ScaleFactor::new(1.25),
        )
        .expect("win");
    let text_node = {
        let w = app.window_mut(wid).expect("w");
        assert_eq!(w.locale(), None);
        assert!(!w.set_locale(None));
        assert!(!w.set_locale(Some("   ")));
        assert!(w.set_locale(Some(" zh-CN ")));
        assert_eq!(w.locale(), Some("zh-CN"));
        assert!(!w.set_locale(Some("zh-CN")));
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        ctx.mount_text(
            root,
            "外观 / 服务器管理",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        )
    };
    let _ = app.step_until_idle(wid, 16.0, 10).expect("settle");
    let idle_out = app.step_window(wid, 16.0).expect("idle");
    assert!(idle_out.idle);

    assert!(app.window_mut(wid).expect("w").set_locale(Some("ja-JP")));
    assert_eq!(app.window(wid).expect("w").locale(), Some("ja-JP"));
    let dirty_out = app.step_window(wid, 16.0).expect("locale repaint");
    assert!(dirty_out.did_layout);
    assert!(dirty_out.did_paint);
    assert!(dirty_out.did_render);

    let mut probe_shaper = TextShaper::new();
    let idx = app
        .window(wid)
        .expect("w")
        .text_byte_index_at(
            text_node,
            LogicalPoint::new(px(8.0), px(8.0)),
            &mut probe_shaper,
        )
        .expect("byte index");
    assert!(idx <= "外观 / 服务器管理".len());
    assert_eq!(
        probe_shaper.locale().map(|l| l.as_str().to_string()),
        Some("ja-JP".to_string())
    );
    let settled = app.step_window(wid, 16.0).expect("resettled");
    assert!(settled.idle);
}

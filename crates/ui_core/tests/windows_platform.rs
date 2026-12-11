#![cfg(target_os = "windows")]

use ui_core::{
    event::{ImeClause, ImeClauseKind},
    math::{LogicalSize, px},
    platform::{
        types::WindowConfig,
        windows::{
            chrome::ChromeLayout,
            ime::{build_ime_clauses, char_index_to_byte},
            window::Win32Window,
        },
    },
};
use windows::Win32::{
    Foundation::{LPARAM, RECT, WPARAM},
    UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT,
        HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, SendMessageW, WM_NCHITTEST,
    },
};

fn pack_pt(x: i32, y: i32) -> LPARAM {
    LPARAM(((x as u16) as isize) | (((y as u16) as isize) << 16))
}

#[test]
fn ime_clauses_and_char_index_mapping_handle_cjk_and_emoji() {
    let text = "三沙😀ab";
    assert_eq!(char_index_to_byte(text, 0), 0);
    assert_eq!(char_index_to_byte(text, 1), 3);
    assert_eq!(char_index_to_byte(text, 2), 6);
    assert_eq!(char_index_to_byte(text, 3), 10);
    assert_eq!(char_index_to_byte(text, 99), text.len());

    let clauses = build_ime_clauses(text, &[1, 1, 2, 0, 0]);
    assert_eq!(
        clauses.as_slice(),
        &[
            ImeClause {
                range: 0..6,
                kind: ImeClauseKind::Target,
            },
            ImeClause {
                range: 6..10,
                kind: ImeClauseKind::Converted,
            },
            ImeClause {
                range: 10..12,
                kind: ImeClauseKind::Raw,
            },
        ]
    );
    assert!(build_ime_clauses("", &[1, 2]).is_empty());
}

#[test]
fn borderless_window_has_zero_nc_frame_and_four_edge_resize_hittest() {
    let mut win = Win32Window::create_hidden(&WindowConfig {
        title: String::from("Kytrix Borderless Test"),
        size: LogicalSize::new(px(900.0), px(640.0)),
        min_size: Some(LogicalSize::new(px(400.0), px(300.0))),
        max_size: None,
        resizable: true,
        borderless_chrome: true,
    })
    .expect("create hidden win32 window");

    let mut wr = RECT::default();
    let mut cr = RECT::default();
    unsafe {
        GetWindowRect(win.hwnd(), &mut wr).expect("GetWindowRect");
        GetClientRect(win.hwnd(), &mut cr).expect("GetClientRect");
    }
    let win_w = wr.right - wr.left;
    let win_h = wr.bottom - wr.top;
    let cli_w = cr.right - cr.left;
    let cli_h = cr.bottom - cr.top;
    assert_eq!(win_w, cli_w);
    assert_eq!(win_h, cli_h);

    let dpr = win.scale_factor().value().max(1.0);
    let border = (8.0 * dpr).round() as i32;
    win.set_chrome_layout(ChromeLayout {
        titlebar_height: (34.0 * dpr).round() as i32,
        resize_border: border,
        maximize_button_rect: Some([cli_w - 80, 0, 38, 34]),
        drag_rects: vec![[160, 0, 200, 34]],
    });

    let hit = |dx: i32, dy: i32| -> u32 {
        unsafe {
            SendMessageW(
                win.hwnd(),
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_pt(wr.left + dx, wr.top + dy)),
            )
            .0 as u32
        }
    };

    assert_eq!(hit(2, 2), HTTOPLEFT);
    assert_eq!(hit(win_w - 2, 2), HTTOPRIGHT);
    assert_eq!(hit(2, win_h - 2), HTBOTTOMLEFT);
    assert_eq!(hit(win_w - 2, win_h - 2), HTBOTTOMRIGHT);
    assert_eq!(hit(2, win_h / 2), HTLEFT);
    assert_eq!(hit(win_w - 2, win_h / 2), HTRIGHT);
    assert_eq!(hit(win_w / 2, 2), HTTOP);
    assert_eq!(hit(win_w / 2, win_h - 2), HTBOTTOM);
    assert_eq!(hit(200, 18), HTCAPTION);
    assert_eq!(hit(cli_w - 60, 18), HTMAXBUTTON);
    assert_eq!(hit(win_w / 2, win_h / 2), HTCLIENT);
}

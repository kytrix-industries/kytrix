use smallvec::SmallVec;
use windows::Win32::{Foundation::*, UI::Input::Ime::*};

use crate::{
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
    platform::types::EditorImeSnapshot,
};

fn with_imc<R>(hwnd: HWND, f: impl FnOnce(HIMC) -> R) -> Option<R> {
    let himc = unsafe { ImmGetContext(hwnd) };
    if himc.is_invalid() {
        return None;
    }
    let out = f(himc);
    unsafe {
        let _ = ImmReleaseContext(hwnd, himc);
    }
    Some(out)
}

fn get_comp_raw(himc: HIMC, flag: IME_COMPOSITION_STRING) -> Vec<u8> {
    let n = unsafe { ImmGetCompositionStringW(himc, flag, None, 0) };
    if n <= 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; n as usize];
    let got =
        unsafe { ImmGetCompositionStringW(himc, flag, Some(buf.as_mut_ptr().cast()), n as u32) };
    buf.truncate(got.max(0) as usize);
    buf
}

fn get_comp_str(himc: HIMC, flag: IME_COMPOSITION_STRING) -> Option<String> {
    let raw = get_comp_raw(himc, flag);
    (raw.len() >= 2).then(|| {
        let u16s: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_ne_bytes(c))
            .collect();
        String::from_utf16_lossy(&u16s)
    })
}

pub fn build_ime_clauses(text: &str, attrs: &[u8]) -> SmallVec<[ImeClause; 4]> {
    let mut out = SmallVec::new();
    let (mut cur, mut start) = (None, 0usize);
    let mut flush = |prev: Option<ImeClauseKind>, s: usize, e: usize| {
        if let Some(kind) = prev
            && s < e
        {
            out.push(ImeClause { range: s..e, kind });
        }
    };
    for (ci, (bi, _)) in text.char_indices().enumerate() {
        let kind = match attrs.get(ci).copied().unwrap_or(0) as u32 {
            ATTR_TARGET_CONVERTED | ATTR_TARGET_NOTCONVERTED => ImeClauseKind::Target,
            ATTR_CONVERTED => ImeClauseKind::Converted,
            _ => ImeClauseKind::Raw,
        };
        if cur != Some(kind) {
            flush(cur, start, bi);
            (cur, start) = (Some(kind), bi);
        }
    }
    flush(cur, start, text.len());
    out
}

pub fn char_index_to_byte(text: &str, char_off: usize) -> usize {
    text.char_indices()
        .nth(char_off)
        .map_or(text.len(), |(b, _)| b)
}

pub(crate) fn handle_ime_composition(hwnd: HWND, lparam: LPARAM, out: &mut Vec<ImeEvent>) {
    let flags = lparam.0 as u32;
    let _ = with_imc(hwnd, |himc| {
        if (flags & GCS_RESULTSTR.0) != 0
            && let Some(text) = get_comp_str(himc, GCS_RESULTSTR)
        {
            out.push(ImeEvent::Commit {
                text: text.into(),
                replace_range: None,
            });
        }
        if (flags & GCS_COMPSTR.0) != 0 {
            let text = get_comp_str(himc, GCS_COMPSTR).unwrap_or_default();
            let pos = unsafe { ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0) };
            let cur_b = char_index_to_byte(&text, pos.max(0) as usize);
            let attrs = get_comp_raw(himc, GCS_COMPATTR);
            out.push(ImeEvent::Preedit(Box::new(ImePreedit {
                clauses: build_ime_clauses(&text, &attrs),
                cursor: Some(cur_b..cur_b),
                text: text.into(),
                replace_range: None,
            })));
        }
    });
}

pub(crate) fn set_ime_spot_client(hwnd: HWND, rect: LogicalRect, dpr: f32) {
    let s = dpr.max(1.0);
    let pt = POINT {
        x: (rect.origin.x.value() * s).round() as i32,
        y: ((rect.origin.y.value() + rect.size.height.value()) * s).round() as i32,
    };
    let _ = with_imc(hwnd, |himc| unsafe {
        let cf = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: pt,
            ..Default::default()
        };
        let cand = CANDIDATEFORM {
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: pt,
            ..Default::default()
        };
        let _ = ImmSetCompositionWindow(himc, &cf);
        let _ = ImmSetCandidateWindow(himc, &cand);
    });
}

pub(crate) fn cancel_ime(hwnd: HWND) {
    let _ = with_imc(hwnd, |himc| unsafe {
        let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
    });
}

pub(crate) fn sync_ime_snapshot(
    hwnd: HWND,
    active: &mut bool,
    editor_id: &mut Option<u64>,
    snapshot: Option<&EditorImeSnapshot>,
    dpr: f32,
) {
    let wants = snapshot.is_some();
    let next_id = snapshot.map(|s| s.editor_id);
    if *editor_id != next_id {
        cancel_ime(hwnd);
        *editor_id = next_id;
    }
    if *active != wants {
        *active = wants;
        unsafe {
            let _ =
                ImmAssociateContextEx(hwnd, HIMC::default(), if wants { IACE_DEFAULT } else { 0 });
        }
    }
    if let Some(snap) = snapshot {
        set_ime_spot_client(hwnd, snap.caret_rect, dpr);
    }
}

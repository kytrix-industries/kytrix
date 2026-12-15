use smallvec::SmallVec;
use windows::Win32::{Foundation::*, UI::Input::Ime::*};

use crate::{
    event::{EditorImeSnapshot, ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
};

pub(crate) fn with_imc<R>(hwnd: HWND, f: impl FnOnce(HIMC) -> R) -> Option<R> {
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

pub(crate) fn read_comp_bytes(query: &mut dyn FnMut(Option<&mut [u8]>) -> i32) -> Vec<u8> {
    let n = query(None);
    if n <= 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; n as usize];
    let got = query(Some(&mut buf));
    buf.truncate(got.max(0) as usize);
    buf
}

pub(crate) fn query_imm_comp_string(
    himc: HIMC,
    flag: IME_COMPOSITION_STRING,
    buf: Option<&mut [u8]>,
) -> i32 {
    let len = buf.as_ref().map_or(0, |b| b.len() as u32);
    let ptr = buf.map(|b| b.as_mut_ptr().cast());
    unsafe { ImmGetCompositionStringW(himc, flag, ptr, len) }
}

fn get_comp_raw(himc: HIMC, flag: IME_COMPOSITION_STRING) -> Vec<u8> {
    read_comp_bytes(&mut |buf| query_imm_comp_string(himc, flag, buf))
}

pub(crate) fn decode_utf16_le_bytes(raw: &[u8]) -> Option<String> {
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

fn get_comp_str(himc: HIMC, flag: IME_COMPOSITION_STRING) -> Option<String> {
    let raw = get_comp_raw(himc, flag);
    decode_utf16_le_bytes(&raw)
}

pub fn build_ime_clauses(text: &str, attrs: &[u8]) -> SmallVec<[ImeClause; 4]> {
    let mut out = SmallVec::new();
    let (mut cur, mut start, mut u16_idx) = (None, 0usize, 0usize);
    let mut flush = |prev: Option<ImeClauseKind>, s: usize, e: usize| {
        if let Some(kind) = prev
            && s < e
        {
            out.push(ImeClause { range: s..e, kind });
        }
    };
    for (bi, ch) in text.char_indices() {
        let kind = match attrs.get(u16_idx).copied().unwrap_or(0) as u32 {
            ATTR_TARGET_CONVERTED | ATTR_TARGET_NOTCONVERTED => ImeClauseKind::Target,
            ATTR_CONVERTED => ImeClauseKind::Converted,
            _ => ImeClauseKind::Raw,
        };
        if cur != Some(kind) {
            flush(cur, start, bi);
            (cur, start) = (Some(kind), bi);
        }
        u16_idx += ch.len_utf16();
    }
    flush(cur, start, text.len());
    out
}

pub fn utf16_unit_to_byte(text: &str, utf16_off: usize) -> usize {
    let mut units = 0usize;
    for (bi, ch) in text.char_indices() {
        if units >= utf16_off {
            return bi;
        }
        units += ch.len_utf16();
    }
    text.len()
}

pub(crate) fn compute_ime_spot(rect: LogicalRect, dpr: f32) -> POINT {
    let s = dpr.max(1.0);
    POINT {
        x: (rect.origin.x.value() * s).round() as i32,
        y: ((rect.origin.y.value() + rect.size.height.value()) * s).round() as i32,
    }
}

pub(crate) fn compose_ime_events(
    flags: u32,
    result_str: Option<String>,
    comp_str: Option<String>,
    cursor_utf16: i32,
    attrs: &[u8],
    out: &mut Vec<ImeEvent>,
) {
    if (flags & GCS_RESULTSTR.0) != 0
        && let Some(text) = result_str
    {
        out.push(ImeEvent::Commit {
            text: text.into(),
            replace_range: None,
        });
    }
    if (flags & GCS_COMPSTR.0) != 0 {
        let text = comp_str.unwrap_or_default();
        let cur_b = utf16_unit_to_byte(&text, cursor_utf16.max(0) as usize);
        out.push(ImeEvent::Preedit(Box::new(ImePreedit {
            clauses: build_ime_clauses(&text, attrs),
            cursor: Some(cur_b..cur_b),
            text: text.into(),
            replace_range: None,
        })));
    }
}

pub(crate) fn handle_ime_composition(hwnd: HWND, lparam: LPARAM, out: &mut Vec<ImeEvent>) {
    let flags = lparam.0 as u32;
    let _ = with_imc(hwnd, |himc| {
        let result_str = ((flags & GCS_RESULTSTR.0) != 0)
            .then(|| get_comp_str(himc, GCS_RESULTSTR))
            .flatten();
        let comp_str = ((flags & GCS_COMPSTR.0) != 0)
            .then(|| get_comp_str(himc, GCS_COMPSTR))
            .flatten();
        let pos = if (flags & GCS_COMPSTR.0) != 0 {
            unsafe { ImmGetCompositionStringW(himc, GCS_CURSORPOS, None, 0) }
        } else {
            0
        };
        let attrs = if (flags & GCS_COMPSTR.0) != 0 {
            get_comp_raw(himc, GCS_COMPATTR)
        } else {
            Vec::new()
        };
        compose_ime_events(flags, result_str, comp_str, pos, &attrs, out);
    });
}

pub(crate) fn set_ime_spot_client(hwnd: HWND, rect: LogicalRect, dpr: f32) {
    let pt = compute_ime_spot(rect, dpr);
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

use std::{cell::RefCell, rc::Rc};

use windows::{
    Win32::{
        Foundation::{
            E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HWND, LPARAM, POINT, RECT, S_FALSE, S_OK,
            WPARAM,
        },
        Graphics::Gdi::ClientToScreen,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, FORMATETC, IDataObject,
            },
            Variant::VARIANT,
        },
        UI::{
            TextServices::{
                CLSID_TF_ThreadMgr, GUID_COMPARTMENT_KEYBOARD_DISABLED, ITextStoreACP,
                ITextStoreACP_Impl, ITextStoreACPSink, ITfCompartmentMgr, ITfCompositionView,
                ITfContext, ITfContextOwnerCompositionServices, ITfContextOwnerCompositionSink,
                ITfContextOwnerCompositionSink_Impl, ITfDocumentMgr, ITfKeystrokeMgr,
                ITfMessagePump, ITfRange, ITfRangeACP, ITfThreadMgr, TF_POPF_ALL, TS_AE_END,
                TS_AS_LAYOUT_CHANGE, TS_AS_SEL_CHANGE, TS_AS_TEXT_CHANGE, TS_ATTRVAL,
                TS_DEFAULT_SELECTION, TS_E_INVALIDPOS, TS_E_NOINTERFACE, TS_E_NOLOCK,
                TS_E_NOOBJECT, TS_E_SYNCHRONOUS, TS_IAS_NOQUERY, TS_IAS_QUERYONLY, TS_LC_CHANGE,
                TS_LF_READ, TS_LF_READWRITE, TS_LF_SYNC, TS_RT_PLAIN, TS_RUNINFO, TS_S_ASYNC,
                TS_SD_READONLY, TS_SELECTION_ACP, TS_SELECTIONSTYLE, TS_SS_NOHIDDENTEXT,
                TS_ST_NONE, TS_STATUS, TS_TEXTCHANGE,
            },
            WindowsAndMessaging::{GetClientRect, MSG, PM_REMOVE, PeekMessageW},
        },
    },
    core::{BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, implement},
};

use crate::{
    event::{ImeClause, ImeClauseKind, ImeEvent, ImePreedit},
    math::LogicalRect,
    platform::{EditorImeSnapshot, ImeInputPurpose},
    text::TextBuffer,
};

const ACTIVE_VIEW_COOKIE: u32 = 0;

struct ThreadTsfPump {
    message_pump: Option<ITfMessagePump>,
    keystroke_mgr: Option<ITfKeystrokeMgr>,
    ref_count: usize,
}

thread_local! {
    static THREAD_TSF_PUMP: RefCell<Option<ThreadTsfPump>> = const { RefCell::new(None) };
}

fn register_thread_pump(thread_mgr: &ITfThreadMgr) {
    let message_pump = thread_mgr.cast::<ITfMessagePump>().ok();
    let keystroke_mgr = thread_mgr.cast::<ITfKeystrokeMgr>().ok();
    THREAD_TSF_PUMP.with(|slot| {
        let mut guard = slot.borrow_mut();
        match guard.as_mut() {
            Some(existing) => {
                existing.ref_count += 1;
            }
            None => {
                *guard = Some(ThreadTsfPump {
                    message_pump,
                    keystroke_mgr,
                    ref_count: 1,
                });
            }
        }
    });
}

fn unregister_thread_pump() {
    THREAD_TSF_PUMP.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(existing) = guard.as_mut() {
            existing.ref_count = existing.ref_count.saturating_sub(1);
            if existing.ref_count == 0 {
                *guard = None;
            }
        }
    });
}

pub(crate) fn peek_message_tsf(msg: &mut MSG) -> bool {
    let pump =
        THREAD_TSF_PUMP.with(|slot| slot.borrow().as_ref().and_then(|p| p.message_pump.clone()));
    if let Some(mp) = pump {
        let mut has_msg = BOOL(0);
        if unsafe { mp.PeekMessageW(msg, HWND::default(), 0, 0, PM_REMOVE.0, &mut has_msg) }.is_ok()
        {
            return has_msg.as_bool();
        }
    }
    unsafe { PeekMessageW(msg, None, 0, 0, PM_REMOVE) }.as_bool()
}

pub(crate) fn filter_key_message_tsf(is_down: bool, wparam: WPARAM, lparam: LPARAM) -> bool {
    let mgr =
        THREAD_TSF_PUMP.with(|slot| slot.borrow().as_ref().and_then(|p| p.keystroke_mgr.clone()));
    let Some(km) = mgr else {
        return false;
    };
    unsafe {
        if is_down {
            if km.TestKeyDown(wparam, lparam).is_ok_and(BOOL::as_bool)
                && km.KeyDown(wparam, lparam).is_ok_and(BOOL::as_bool)
            {
                return true;
            }
        } else if km.TestKeyUp(wparam, lparam).is_ok_and(BOOL::as_bool)
            && km.KeyUp(wparam, lparam).is_ok_and(BOOL::as_bool)
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, Default)]
pub struct TsfBridge {
    active: bool,
    caret_rect: LogicalRect,
    composition_start_utf16: usize,
    composition_end_utf16: usize,
    pending_events: Vec<ImeEvent>,
}

impl TsfBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        self.pending_events.push(if active {
            ImeEvent::Enabled
        } else {
            ImeEvent::Disabled
        });
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_caret_rect(&mut self, rect: LogicalRect) {
        self.caret_rect = rect;
    }

    pub fn caret_rect(&self) -> LogicalRect {
        self.caret_rect
    }

    pub fn get_text_utf16(&self, buffer: &TextBuffer, acp_start: usize, acp_end: usize) -> String {
        let start = buffer.utf16_to_byte(acp_start);
        let end = buffer.utf16_to_byte(acp_end);
        buffer.slice_string(start, end)
    }

    pub fn on_tsf_composition_update(
        &mut self,
        text: &str,
        cursor_utf16: Option<(usize, usize)>,
        clause_ranges_utf16: &[(usize, usize, ImeClauseKind)],
    ) {
        let cursor = cursor_utf16.map(|(s, e)| {
            let bs = utf16_offset_to_byte(text, s);
            let be = utf16_offset_to_byte(text, e);
            bs..be
        });
        let mut clauses = smallvec::SmallVec::new();
        for &(s, e, kind) in clause_ranges_utf16 {
            let bs = utf16_offset_to_byte(text, s);
            let be = utf16_offset_to_byte(text, e);
            if bs < be {
                clauses.push(ImeClause {
                    range: bs..be,
                    kind,
                });
            }
        }
        self.composition_end_utf16 = self.composition_start_utf16 + text.encode_utf16().count();
        self.pending_events
            .push(ImeEvent::Preedit(Box::new(ImePreedit {
                text: text.into(),
                cursor,
                clauses,
                replace_range: None,
            })));
    }

    pub fn on_tsf_commit(
        &mut self,
        buffer: &TextBuffer,
        text: &str,
        replace_utf16: Option<(usize, usize)>,
    ) {
        let replace_range = replace_utf16.map(|(s, e)| {
            let bs = buffer.utf16_to_byte(s);
            let be = buffer.utf16_to_byte(e);
            bs..be
        });
        self.composition_start_utf16 = 0;
        self.composition_end_utf16 = 0;
        self.pending_events.push(ImeEvent::Commit {
            text: text.into(),
            replace_range,
        });
    }

    pub fn on_tsf_cancel(&mut self) {
        self.composition_start_utf16 = 0;
        self.composition_end_utf16 = 0;
        self.pending_events.push(ImeEvent::Cancel);
    }

    pub fn drain_events(&mut self) -> Vec<ImeEvent> {
        std::mem::take(&mut self.pending_events)
    }
}

struct StoreCore {
    hwnd: HWND,
    sink: Option<ITextStoreACPSink>,
    sink_mask: u32,
    lock_type: u32,
    pending_async_lock: u32,
    read_only: bool,
    buffer_utf16: Vec<u16>,
    sel_start_utf16: usize,
    sel_end_utf16: usize,
    has_composition: bool,
    comp_start_utf16: usize,
    comp_end_utf16: usize,
    pre_comp_buffer_utf16: Vec<u16>,
    pre_comp_replace_start_utf16: usize,
    pre_comp_replace_end_utf16: usize,
    comp_dirty_in_lock: bool,
    lock_start_buffer_utf16: Vec<u16>,
    direct_edit_in_lock: bool,
    caret_screen_rect: RECT,
    field_screen_rect: RECT,
    pending_events: Vec<ImeEvent>,
}

impl StoreCore {
    fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            sink: None,
            sink_mask: 0,
            lock_type: 0,
            pending_async_lock: 0,
            read_only: false,
            buffer_utf16: Vec::new(),
            sel_start_utf16: 0,
            sel_end_utf16: 0,
            has_composition: false,
            comp_start_utf16: 0,
            comp_end_utf16: 0,
            pre_comp_buffer_utf16: Vec::new(),
            pre_comp_replace_start_utf16: 0,
            pre_comp_replace_end_utf16: 0,
            comp_dirty_in_lock: false,
            lock_start_buffer_utf16: Vec::new(),
            direct_edit_in_lock: false,
            caret_screen_rect: RECT::default(),
            field_screen_rect: RECT::default(),
            pending_events: Vec::with_capacity(16),
        }
    }

    fn has_read_lock(&self) -> bool {
        (self.lock_type & TS_LF_READ.0) == TS_LF_READ.0
    }

    fn has_write_lock(&self) -> bool {
        (self.lock_type & TS_LF_READWRITE.0) == TS_LF_READWRITE.0
    }

    fn apply_utf16_replace(&mut self, start: usize, end: usize, insert: &[u16]) -> TS_TEXTCHANGE {
        let len = self.buffer_utf16.len();
        let lo = start.min(end).min(len);
        let hi = start.max(end).min(len);
        let new_end = lo + insert.len();
        self.buffer_utf16.splice(lo..hi, insert.iter().copied());
        self.sel_start_utf16 = new_end;
        self.sel_end_utf16 = new_end;
        if self.has_composition {
            let delta = new_end as isize - hi as isize;
            if lo < self.comp_start_utf16 {
                self.comp_start_utf16 = lo;
            }
            if hi <= self.comp_end_utf16 {
                self.comp_end_utf16 = (self.comp_end_utf16 as isize + delta).clamp(
                    self.comp_start_utf16 as isize,
                    self.buffer_utf16.len() as isize,
                ) as usize;
            } else {
                self.comp_end_utf16 = new_end.min(self.buffer_utf16.len());
            }
            self.comp_dirty_in_lock = true;
        } else {
            self.direct_edit_in_lock = true;
        }
        TS_TEXTCHANGE {
            acpStart: lo as i32,
            acpOldEnd: hi as i32,
            acpNewEnd: new_end as i32,
        }
    }

    fn flush_lock_edits(&mut self) {
        if self.has_composition {
            if self.comp_dirty_in_lock {
                self.comp_dirty_in_lock = false;
                let lo = self.comp_start_utf16.min(self.buffer_utf16.len());
                let hi = self.comp_end_utf16.clamp(lo, self.buffer_utf16.len());
                let preedit_text = String::from_utf16_lossy(&self.buffer_utf16[lo..hi]);
                let cur_start_u16 = self.sel_start_utf16.clamp(lo, hi) - lo;
                let cur_end_u16 = self.sel_end_utf16.clamp(lo, hi) - lo;
                let cur_start = utf16_offset_to_byte(&preedit_text, cur_start_u16);
                let cur_end = utf16_offset_to_byte(&preedit_text, cur_end_u16);
                let mut clauses = smallvec::SmallVec::new();
                if !preedit_text.is_empty() {
                    clauses.push(ImeClause {
                        range: 0..preedit_text.len(),
                        kind: ImeClauseKind::Target,
                    });
                }
                self.pending_events
                    .push(ImeEvent::Preedit(Box::new(ImePreedit {
                        text: preedit_text.into(),
                        cursor: Some(cur_start..cur_end),
                        clauses,
                        replace_range: None,
                    })));
            }
            self.direct_edit_in_lock = false;
            return;
        }

        if self.direct_edit_in_lock {
            self.direct_edit_in_lock = false;
            if let Some(ev) =
                diff_utf16_to_commit(&self.lock_start_buffer_utf16, &self.buffer_utf16)
            {
                self.pending_events.push(ev);
            }
        }
    }

    fn finish_composition(&mut self, range_override: Option<(usize, usize)>) {
        if !self.has_composition {
            return;
        }
        let (lo, hi) = match range_override {
            Some((s, e)) => {
                let s = s.min(self.buffer_utf16.len());
                let e = e.clamp(s, self.buffer_utf16.len());
                (s, e)
            }
            None => {
                let s = self.comp_start_utf16.min(self.buffer_utf16.len());
                let e = self.comp_end_utf16.clamp(s, self.buffer_utf16.len());
                (s, e)
            }
        };
        let committed = String::from_utf16_lossy(&self.buffer_utf16[lo..hi]);
        let pre_text = String::from_utf16_lossy(&self.pre_comp_buffer_utf16);
        let rep_start = utf16_offset_to_byte(&pre_text, self.pre_comp_replace_start_utf16);
        let rep_end = utf16_offset_to_byte(&pre_text, self.pre_comp_replace_end_utf16);
        self.has_composition = false;
        self.comp_start_utf16 = 0;
        self.comp_end_utf16 = 0;
        self.comp_dirty_in_lock = false;
        self.direct_edit_in_lock = false;
        if committed.is_empty() && rep_start == rep_end {
            self.pending_events.push(ImeEvent::Cancel);
        } else {
            self.pending_events.push(ImeEvent::Commit {
                text: committed.into(),
                replace_range: Some(rep_start..rep_end),
            });
        }
    }
}

#[implement(ITextStoreACP, ITfContextOwnerCompositionSink)]
struct KytrixTextStore {
    core: Rc<RefCell<StoreCore>>,
}

impl KytrixTextStore {
    fn new(core: Rc<RefCell<StoreCore>>) -> Self {
        Self { core }
    }
}

impl ITextStoreACP_Impl for KytrixTextStore_Impl {
    fn AdviseSink(
        &self,
        riid: *const GUID,
        punk: Ref<IUnknown>,
        dwmask: u32,
    ) -> windows::core::Result<()> {
        if riid.is_null() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        if unsafe { *riid } != ITextStoreACPSink::IID {
            return Err(Error::from_hresult(TS_E_NOINTERFACE));
        }
        let Some(unk) = punk.as_ref() else {
            return Err(Error::from_hresult(E_INVALIDARG));
        };
        let sink: ITextStoreACPSink = unk.cast()?;
        let mut core = self.core.borrow_mut();
        core.sink = Some(sink);
        core.sink_mask = dwmask;
        Ok(())
    }

    fn UnadviseSink(&self, _punk: Ref<IUnknown>) -> windows::core::Result<()> {
        let mut core = self.core.borrow_mut();
        core.sink = None;
        core.sink_mask = 0;
        Ok(())
    }

    fn RequestLock(&self, dwlockflags: u32) -> windows::core::Result<HRESULT> {
        let sink = {
            let mut core = self.core.borrow_mut();
            let Some(sink) = core.sink.clone() else {
                return Err(Error::from_hresult(E_FAIL));
            };
            if core.lock_type != 0 {
                if (dwlockflags & TS_LF_SYNC) != 0 {
                    return Ok(TS_E_SYNCHRONOUS);
                }
                core.pending_async_lock |= dwlockflags & !TS_LF_SYNC;
                return Ok(TS_S_ASYNC);
            }
            core.lock_type = dwlockflags & !TS_LF_SYNC;
            if (core.lock_type & TS_LF_READWRITE.0) == TS_LF_READWRITE.0 {
                core.lock_start_buffer_utf16 = core.buffer_utf16.clone();
                core.direct_edit_in_lock = false;
                core.comp_dirty_in_lock = false;
            }
            sink
        };

        let grant_flags = if (dwlockflags & TS_LF_READWRITE.0) == TS_LF_READWRITE.0 {
            TS_LF_READWRITE
        } else {
            TS_LF_READ
        };
        let hr = unsafe { sink.OnLockGranted(grant_flags) }
            .err()
            .map_or(S_OK, |e| e.code());

        loop {
            let next_async = {
                let mut core = self.core.borrow_mut();
                if (core.lock_type & TS_LF_READWRITE.0) == TS_LF_READWRITE.0 {
                    core.flush_lock_edits();
                }
                core.lock_type = 0;
                let queued = core.pending_async_lock;
                core.pending_async_lock = 0;
                if queued == 0 {
                    break;
                }
                core.lock_type = queued;
                if (queued & TS_LF_READWRITE.0) == TS_LF_READWRITE.0 {
                    core.lock_start_buffer_utf16 = core.buffer_utf16.clone();
                    core.direct_edit_in_lock = false;
                    core.comp_dirty_in_lock = false;
                }
                queued
            };
            let next_flags = if (next_async & TS_LF_READWRITE.0) == TS_LF_READWRITE.0 {
                TS_LF_READWRITE
            } else {
                TS_LF_READ
            };
            let _ = unsafe { sink.OnLockGranted(next_flags) };
        }

        Ok(hr)
    }

    fn GetStatus(&self) -> windows::core::Result<TS_STATUS> {
        let core = self.core.borrow();
        Ok(TS_STATUS {
            dwDynamicFlags: if core.read_only { TS_SD_READONLY } else { 0 },
            dwStaticFlags: TS_SS_NOHIDDENTEXT,
        })
    }

    fn QueryInsert(
        &self,
        acpteststart: i32,
        acptestend: i32,
        _cch: u32,
        pacpresultstart: *mut i32,
        pacpresultend: *mut i32,
    ) -> windows::core::Result<()> {
        if pacpresultstart.is_null() || pacpresultend.is_null() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let core = self.core.borrow();
        let len = core.buffer_utf16.len() as i32;
        if acpteststart < 0 || acptestend < acpteststart || acptestend > len {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        unsafe {
            *pacpresultstart = acpteststart;
            *pacpresultend = acptestend;
        }
        Ok(())
    }

    fn GetSelection(
        &self,
        ulindex: u32,
        ulcount: u32,
        pselection: *mut TS_SELECTION_ACP,
        pcfetched: *mut u32,
    ) -> windows::core::Result<()> {
        if pselection.is_null() || pcfetched.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let core = self.core.borrow();
        if !core.has_read_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        if ulcount == 0 {
            unsafe {
                *pcfetched = 0;
            }
            return Ok(());
        }
        if ulindex != TS_DEFAULT_SELECTION && ulindex != 0 {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        unsafe {
            *pselection = TS_SELECTION_ACP {
                acpStart: core.sel_start_utf16 as i32,
                acpEnd: core.sel_end_utf16 as i32,
                style: TS_SELECTIONSTYLE {
                    ase: TS_AE_END,
                    fInterimChar: BOOL(0),
                },
            };
            *pcfetched = 1;
        }
        Ok(())
    }

    fn SetSelection(
        &self,
        ulcount: u32,
        pselection: *const TS_SELECTION_ACP,
    ) -> windows::core::Result<()> {
        if ulcount == 0 {
            return Ok(());
        }
        if pselection.is_null() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let mut core = self.core.borrow_mut();
        if !core.has_write_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        let sel = unsafe { *pselection };
        let len = core.buffer_utf16.len() as i32;
        if sel.acpStart < 0 || sel.acpEnd < sel.acpStart || sel.acpEnd > len {
            return Err(Error::from_hresult(TS_E_INVALIDPOS));
        }
        core.sel_start_utf16 = sel.acpStart as usize;
        core.sel_end_utf16 = sel.acpEnd as usize;
        if core.has_composition {
            core.comp_dirty_in_lock = true;
        }
        Ok(())
    }

    fn GetText(
        &self,
        acpstart: i32,
        acpend: i32,
        pchplain: PWSTR,
        cchplainreq: u32,
        pcchplainret: *mut u32,
        prgruninfo: *mut TS_RUNINFO,
        cruninforeq: u32,
        pcruninforet: *mut u32,
        pacpnext: *mut i32,
    ) -> windows::core::Result<()> {
        let core = self.core.borrow();
        if !core.has_read_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        let len = core.buffer_utf16.len() as i32;
        if acpstart < 0 || acpstart > len {
            return Err(Error::from_hresult(TS_E_INVALIDPOS));
        }
        let end = if acpend == -1 { len } else { acpend.min(len) };
        if end < acpstart {
            return Err(Error::from_hresult(TS_E_INVALIDPOS));
        }
        let avail = (end - acpstart) as usize;
        let copy_len = if !pchplain.is_null() && cchplainreq > 0 {
            avail.min(cchplainreq as usize)
        } else if cchplainreq == 0 && pchplain.is_null() {
            avail
        } else {
            0
        };
        if !pchplain.is_null() && copy_len > 0 {
            let src = &core.buffer_utf16[acpstart as usize..acpstart as usize + copy_len];
            unsafe {
                std::ptr::copy_nonoverlapping(src.as_ptr(), pchplain.0, copy_len);
            }
        }
        if !pcchplainret.is_null() {
            unsafe {
                *pcchplainret = copy_len as u32;
            }
        }
        if !prgruninfo.is_null() && cruninforeq > 0 && copy_len > 0 {
            unsafe {
                *prgruninfo = TS_RUNINFO {
                    uCount: copy_len as u32,
                    r#type: TS_RT_PLAIN,
                };
            }
            if !pcruninforet.is_null() {
                unsafe {
                    *pcruninforet = 1;
                }
            }
        } else if !pcruninforet.is_null() {
            unsafe {
                *pcruninforet = 0;
            }
        }
        if !pacpnext.is_null() {
            unsafe {
                *pacpnext = acpstart + copy_len as i32;
            }
        }
        Ok(())
    }

    fn SetText(
        &self,
        _dwflags: u32,
        acpstart: i32,
        acpend: i32,
        pchtext: &PCWSTR,
        cch: u32,
    ) -> windows::core::Result<TS_TEXTCHANGE> {
        let mut core = self.core.borrow_mut();
        if !core.has_write_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        let len = core.buffer_utf16.len() as i32;
        if acpstart < 0 || acpend < acpstart || acpend > len {
            return Err(Error::from_hresult(TS_E_INVALIDPOS));
        }
        let slice = if cch > 0 && !pchtext.is_null() {
            unsafe { std::slice::from_raw_parts(pchtext.0, cch as usize) }
        } else {
            &[]
        };
        Ok(core.apply_utf16_replace(acpstart as usize, acpend as usize, slice))
    }

    fn GetFormattedText(&self, _acpstart: i32, _acpend: i32) -> windows::core::Result<IDataObject> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetEmbedded(
        &self,
        _acppos: i32,
        _rguidservice: *const GUID,
        _riid: *const GUID,
    ) -> windows::core::Result<IUnknown> {
        Err(Error::from_hresult(TS_E_NOOBJECT))
    }

    fn QueryInsertEmbedded(
        &self,
        _pguidservice: *const GUID,
        _pformatetc: *const FORMATETC,
    ) -> windows::core::Result<BOOL> {
        Ok(BOOL(0))
    }

    fn InsertEmbedded(
        &self,
        _dwflags: u32,
        _acpstart: i32,
        _acpend: i32,
        _pdataobject: Ref<IDataObject>,
    ) -> windows::core::Result<TS_TEXTCHANGE> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn InsertTextAtSelection(
        &self,
        dwflags: u32,
        pchtext: &PCWSTR,
        cch: u32,
        pacpstart: *mut i32,
        pacpend: *mut i32,
        pchange: *mut TS_TEXTCHANGE,
    ) -> windows::core::Result<()> {
        let mut core = self.core.borrow_mut();
        if !core.has_write_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        let lo = core.sel_start_utf16;
        let hi = core.sel_end_utf16;
        if (dwflags & TS_IAS_QUERYONLY) != 0 {
            if !pacpstart.is_null() {
                unsafe {
                    *pacpstart = lo as i32;
                }
            }
            if !pacpend.is_null() {
                unsafe {
                    *pacpend = hi as i32;
                }
            }
            return Ok(());
        }
        let slice = if cch > 0 && !pchtext.is_null() {
            unsafe { std::slice::from_raw_parts(pchtext.0, cch as usize) }
        } else {
            &[]
        };
        let change = core.apply_utf16_replace(lo, hi, slice);
        if (dwflags & TS_IAS_NOQUERY) == 0 {
            if !pacpstart.is_null() {
                unsafe {
                    *pacpstart = change.acpStart;
                }
            }
            if !pacpend.is_null() {
                unsafe {
                    *pacpend = change.acpNewEnd;
                }
            }
        }
        if !pchange.is_null() {
            unsafe {
                *pchange = change;
            }
        }
        Ok(())
    }

    fn InsertEmbeddedAtSelection(
        &self,
        _dwflags: u32,
        _pdataobject: Ref<IDataObject>,
        _pacpstart: *mut i32,
        _pacpend: *mut i32,
        _pchange: *mut TS_TEXTCHANGE,
    ) -> windows::core::Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn RequestSupportedAttrs(
        &self,
        _dwflags: u32,
        _cfilterattrs: u32,
        _pafilterattrs: *const GUID,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn RequestAttrsAtPosition(
        &self,
        _acppos: i32,
        _cfilterattrs: u32,
        _pafilterattrs: *const GUID,
        _dwflags: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn RequestAttrsTransitioningAtPosition(
        &self,
        _acppos: i32,
        _cfilterattrs: u32,
        _pafilterattrs: *const GUID,
        _dwflags: u32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn FindNextAttrTransition(
        &self,
        _acpstart: i32,
        _acphalt: i32,
        _cfilterattrs: u32,
        _pafilterattrs: *const GUID,
        _dwflags: u32,
        pacpnext: *mut i32,
        pffound: *mut BOOL,
        plfoundoffset: *mut i32,
    ) -> windows::core::Result<()> {
        if !pacpnext.is_null() {
            unsafe {
                *pacpnext = 0;
            }
        }
        if !pffound.is_null() {
            unsafe {
                *pffound = BOOL(0);
            }
        }
        if !plfoundoffset.is_null() {
            unsafe {
                *plfoundoffset = 0;
            }
        }
        Ok(())
    }

    fn RetrieveRequestedAttrs(
        &self,
        _ulcount: u32,
        _paattrvals: *mut TS_ATTRVAL,
        pcfetched: *mut u32,
    ) -> windows::core::Result<()> {
        if !pcfetched.is_null() {
            unsafe {
                *pcfetched = 0;
            }
        }
        Ok(())
    }

    fn GetEndACP(&self) -> windows::core::Result<i32> {
        let core = self.core.borrow();
        if !core.has_read_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        Ok(core.buffer_utf16.len() as i32)
    }

    fn GetActiveView(&self) -> windows::core::Result<u32> {
        Ok(ACTIVE_VIEW_COOKIE)
    }

    fn GetACPFromPoint(
        &self,
        _vcview: u32,
        _ptscreen: *const POINT,
        _dwflags: u32,
    ) -> windows::core::Result<i32> {
        let core = self.core.borrow();
        if !core.has_read_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        Ok(core.sel_end_utf16 as i32)
    }

    fn GetTextExt(
        &self,
        vcview: u32,
        _acpstart: i32,
        _acpend: i32,
        prc: *mut RECT,
        pfclipped: *mut BOOL,
    ) -> windows::core::Result<()> {
        if prc.is_null() || pfclipped.is_null() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        if vcview != ACTIVE_VIEW_COOKIE {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let core = self.core.borrow();
        if !core.has_read_lock() {
            return Err(Error::from_hresult(TS_E_NOLOCK));
        }
        unsafe {
            *prc = core.caret_screen_rect;
            *pfclipped = BOOL(0);
        }
        Ok(())
    }

    fn GetScreenExt(&self, vcview: u32) -> windows::core::Result<RECT> {
        if vcview != ACTIVE_VIEW_COOKIE {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let core = self.core.borrow();
        if core.field_screen_rect.right > core.field_screen_rect.left
            && core.field_screen_rect.bottom > core.field_screen_rect.top
        {
            return Ok(core.field_screen_rect);
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(core.hwnd, &mut rc);
            let mut tl = POINT {
                x: rc.left,
                y: rc.top,
            };
            let mut br = POINT {
                x: rc.right,
                y: rc.bottom,
            };
            let _ = ClientToScreen(core.hwnd, &mut tl);
            let _ = ClientToScreen(core.hwnd, &mut br);
            Ok(RECT {
                left: tl.x,
                top: tl.y,
                right: br.x,
                bottom: br.y,
            })
        }
    }

    fn GetWnd(&self, vcview: u32) -> windows::core::Result<HWND> {
        if vcview != ACTIVE_VIEW_COOKIE {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        Ok(self.core.borrow().hwnd)
    }
}

impl ITfContextOwnerCompositionSink_Impl for KytrixTextStore_Impl {
    fn OnStartComposition(
        &self,
        pcomposition: Ref<ITfCompositionView>,
    ) -> windows::core::Result<BOOL> {
        let range_opt = pcomposition.as_ref().and_then(|c| {
            let r = unsafe { c.GetRange() }.ok()?;
            extract_acp_range(&r)
        });
        let mut core = self.core.borrow_mut();
        if !core.has_composition {
            core.pre_comp_buffer_utf16 = core.buffer_utf16.clone();
            let (s, e) = range_opt.unwrap_or((core.sel_start_utf16, core.sel_end_utf16));
            core.pre_comp_replace_start_utf16 = s;
            core.pre_comp_replace_end_utf16 = e;
            core.comp_start_utf16 = s;
            core.comp_end_utf16 = e;
            core.has_composition = true;
            core.direct_edit_in_lock = false;
            core.pending_events.push(ImeEvent::Enabled);
        }
        Ok(BOOL(1))
    }

    fn OnUpdateComposition(
        &self,
        pcomposition: Ref<ITfCompositionView>,
        prangenew: Ref<ITfRange>,
    ) -> windows::core::Result<()> {
        let range_opt = prangenew.as_ref().and_then(extract_acp_range).or_else(|| {
            pcomposition.as_ref().and_then(|c| {
                let r = unsafe { c.GetRange() }.ok()?;
                extract_acp_range(&r)
            })
        });
        let mut core = self.core.borrow_mut();
        if let Some((s, e)) = range_opt {
            core.comp_start_utf16 = s.min(core.buffer_utf16.len());
            core.comp_end_utf16 = e.clamp(core.comp_start_utf16, core.buffer_utf16.len());
        }
        core.comp_dirty_in_lock = true;
        Ok(())
    }

    fn OnEndComposition(&self, pcomposition: Ref<ITfCompositionView>) -> windows::core::Result<()> {
        let range_opt = pcomposition.as_ref().and_then(|c| {
            let r = unsafe { c.GetRange() }.ok()?;
            extract_acp_range(&r)
        });
        let mut core = self.core.borrow_mut();
        core.finish_composition(range_opt);
        Ok(())
    }
}

pub struct TsfRuntime {
    hwnd: HWND,
    com_uninit: bool,
    thread_mgr: ITfThreadMgr,
    active_doc_mgr: ITfDocumentMgr,
    disabled_doc_mgr: ITfDocumentMgr,
    comp_services: Option<ITfContextOwnerCompositionServices>,
    _text_store: ITextStoreACP,
    core: Rc<RefCell<StoreCore>>,
    active_editor_id: Option<u64>,
    is_active_doc: bool,
}

impl TsfRuntime {
    pub fn attach(hwnd: HWND) -> Option<Self> {
        let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let com_uninit = com_hr == S_OK || com_hr == S_FALSE;
        let thread_mgr: ITfThreadMgr =
            unsafe { CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let client_id = unsafe { thread_mgr.Activate() }.ok()?;

        let core = Rc::new(RefCell::new(StoreCore::new(hwnd)));
        let store_obj = KytrixTextStore::new(Rc::clone(&core));
        let text_store: ITextStoreACP = store_obj.into();
        let store_unk: IUnknown = text_store.cast().ok()?;

        let active_doc_mgr = unsafe { thread_mgr.CreateDocumentMgr() }.ok()?;
        let mut active_ctx: Option<ITfContext> = None;
        let mut edit_cookie: u32 = 0;
        unsafe {
            active_doc_mgr
                .CreateContext(client_id, 0, &store_unk, &mut active_ctx, &mut edit_cookie)
                .ok()?;
        }
        let active_ctx = active_ctx?;
        unsafe {
            active_doc_mgr.Push(&active_ctx).ok()?;
        }
        let comp_services = active_ctx.cast::<ITfContextOwnerCompositionServices>().ok();

        let disabled_doc_mgr = unsafe { thread_mgr.CreateDocumentMgr() }.ok()?;
        let mut disabled_ctx: Option<ITfContext> = None;
        let mut disabled_cookie: u32 = 0;
        unsafe {
            disabled_doc_mgr
                .CreateContext(
                    client_id,
                    0,
                    None::<&IUnknown>,
                    &mut disabled_ctx,
                    &mut disabled_cookie,
                )
                .ok()?;
        }
        if let Some(dctx) = disabled_ctx {
            if let Ok(comp_mgr) = dctx.cast::<ITfCompartmentMgr>()
                && let Ok(comp) =
                    unsafe { comp_mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_DISABLED) }
            {
                let v = VARIANT::from(1i32);
                let _ = unsafe { comp.SetValue(client_id, &v) };
            }
            let _ = unsafe { disabled_doc_mgr.Push(&dctx) };
        }

        let _ = unsafe { thread_mgr.AssociateFocus(hwnd, &disabled_doc_mgr) };
        register_thread_pump(&thread_mgr);

        Some(Self {
            hwnd,
            com_uninit,
            thread_mgr,
            active_doc_mgr,
            disabled_doc_mgr,
            comp_services,
            _text_store: text_store,
            core,
            active_editor_id: None,
            is_active_doc: false,
        })
    }

    pub fn terminate_composition(&mut self) {
        let composing = self.core.borrow().has_composition;
        if composing && let Some(cs) = &self.comp_services {
            let _ = unsafe { cs.TerminateComposition(None::<&ITfCompositionView>) };
        }
        let mut core = self.core.borrow_mut();
        if core.has_composition {
            core.has_composition = false;
            core.comp_start_utf16 = 0;
            core.comp_end_utf16 = 0;
            core.comp_dirty_in_lock = false;
            core.pending_events.push(ImeEvent::Cancel);
        }
    }

    pub fn on_window_focus(&mut self, focused: bool) {
        if !focused {
            self.terminate_composition();
            return;
        }
        let doc = if self.is_active_doc {
            &self.active_doc_mgr
        } else {
            &self.disabled_doc_mgr
        };
        let _ = unsafe { self.thread_mgr.SetFocus(doc) };
    }

    pub fn set_caret_screen_rect(&mut self, rect: RECT) {
        let (sink_opt, changed) = {
            let mut core = self.core.borrow_mut();
            let changed = core.caret_screen_rect != rect;
            core.caret_screen_rect = rect;
            let notify =
                changed && core.lock_type == 0 && (core.sink_mask & TS_AS_LAYOUT_CHANGE) != 0;
            (notify.then(|| core.sink.clone()).flatten(), changed)
        };
        if changed && let Some(sink) = sink_opt {
            let _ = unsafe { sink.OnLayoutChange(TS_LC_CHANGE, ACTIVE_VIEW_COOKIE) };
        }
    }

    pub fn sync_editor_state(
        &mut self,
        snapshot: Option<&EditorImeSnapshot>,
        dpr: f32,
        window_focused: bool,
    ) {
        let wants_active = snapshot
            .is_some_and(|s| matches!(s.purpose, ImeInputPurpose::Text | ImeInputPurpose::Numeric));
        let next_editor_id = wants_active
            .then(|| snapshot.map(|s| s.editor_id))
            .flatten();

        if self.active_editor_id != next_editor_id {
            self.terminate_composition();
            self.active_editor_id = next_editor_id;
        }

        if wants_active != self.is_active_doc {
            self.is_active_doc = wants_active;
            let doc = if wants_active {
                &self.active_doc_mgr
            } else {
                &self.disabled_doc_mgr
            };
            let _ = unsafe { self.thread_mgr.AssociateFocus(self.hwnd, doc) };
            if window_focused {
                let _ = unsafe { self.thread_mgr.SetFocus(doc) };
            }
        }

        let Some(snap) = snapshot.filter(|_| wants_active) else {
            return;
        };

        let caret_rect = logical_rect_to_screen(self.hwnd, snap.caret_rect, dpr);
        let field_rect = logical_rect_to_screen(self.hwnd, snap.field_rect, dpr);
        let new_utf16: Vec<u16> = snap.text.encode_utf16().collect();
        let lo_b = snap
            .selection_start_byte
            .min(snap.selection_end_byte)
            .min(snap.text.len());
        let hi_b = snap
            .selection_start_byte
            .max(snap.selection_end_byte)
            .min(snap.text.len());
        let new_sel_s = snap.text[..lo_b].encode_utf16().count();
        let new_sel_e = snap.text[..hi_b].encode_utf16().count();

        let (sink_opt, mask, text_change, sel_changed, layout_changed) = {
            let mut core = self.core.borrow_mut();
            let layout_changed =
                core.caret_screen_rect != caret_rect || core.field_screen_rect != field_rect;
            core.caret_screen_rect = caret_rect;
            core.field_screen_rect = field_rect;
            if core.has_composition || core.lock_type != 0 {
                let notify_layout = layout_changed
                    && core.lock_type == 0
                    && (core.sink_mask & TS_AS_LAYOUT_CHANGE) != 0;
                (
                    notify_layout.then(|| core.sink.clone()).flatten(),
                    core.sink_mask,
                    None,
                    false,
                    layout_changed,
                )
            } else {
                let text_change = if core.buffer_utf16 != new_utf16 {
                    let old_len = core.buffer_utf16.len() as i32;
                    let new_len = new_utf16.len() as i32;
                    core.buffer_utf16 = new_utf16;
                    Some(TS_TEXTCHANGE {
                        acpStart: 0,
                        acpOldEnd: old_len,
                        acpNewEnd: new_len,
                    })
                } else {
                    None
                };
                let sel_changed =
                    core.sel_start_utf16 != new_sel_s || core.sel_end_utf16 != new_sel_e;
                core.sel_start_utf16 = new_sel_s;
                core.sel_end_utf16 = new_sel_e;
                (
                    core.sink.clone(),
                    core.sink_mask,
                    text_change,
                    sel_changed,
                    layout_changed,
                )
            }
        };

        if let Some(sink) = sink_opt {
            if let Some(tc) = text_change
                && (mask & TS_AS_TEXT_CHANGE) != 0
            {
                let _ = unsafe { sink.OnTextChange(TS_ST_NONE, &tc) };
            }
            if sel_changed && (mask & TS_AS_SEL_CHANGE) != 0 {
                let _ = unsafe { sink.OnSelectionChange() };
            }
            if layout_changed && (mask & TS_AS_LAYOUT_CHANGE) != 0 {
                let _ = unsafe { sink.OnLayoutChange(TS_LC_CHANGE, ACTIVE_VIEW_COOKIE) };
            }
        }
    }

    pub fn drain_events(&mut self) -> Vec<ImeEvent> {
        std::mem::take(&mut self.core.borrow_mut().pending_events)
    }
}

impl Drop for TsfRuntime {
    fn drop(&mut self) {
        self.terminate_composition();
        let _ = unsafe {
            self.thread_mgr
                .AssociateFocus(self.hwnd, None::<&ITfDocumentMgr>)
        };
        let _ = unsafe { self.active_doc_mgr.Pop(TF_POPF_ALL) };
        let _ = unsafe { self.disabled_doc_mgr.Pop(TF_POPF_ALL) };
        unregister_thread_pump();
        let _ = unsafe { self.thread_mgr.Deactivate() };
        if self.com_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn logical_rect_to_screen(hwnd: HWND, rect: LogicalRect, dpr: f32) -> RECT {
    let scale = dpr.max(1.0);
    let mut tl = POINT {
        x: (rect.origin.x.value() * scale).round() as i32,
        y: (rect.origin.y.value() * scale).round() as i32,
    };
    let mut br = POINT {
        x: ((rect.origin.x.value() + rect.size.width.value().max(1.0)) * scale).round() as i32,
        y: ((rect.origin.y.value() + rect.size.height.value().max(1.0)) * scale).round() as i32,
    };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut tl);
        let _ = ClientToScreen(hwnd, &mut br);
    }
    RECT {
        left: tl.x,
        top: tl.y,
        right: br.x,
        bottom: br.y,
    }
}

fn extract_acp_range(range: &ITfRange) -> Option<(usize, usize)> {
    let acp: ITfRangeACP = range.cast().ok()?;
    let mut anchor = 0i32;
    let mut len = 0i32;
    unsafe { acp.GetExtent(&mut anchor, &mut len) }.ok()?;
    let start = anchor.max(0) as usize;
    let end = start + len.max(0) as usize;
    Some((start, end))
}

fn diff_utf16_to_commit(old: &[u16], new: &[u16]) -> Option<ImeEvent> {
    if old == new {
        return None;
    }
    let mut prefix = 0usize;
    let min_len = old.len().min(new.len());
    while prefix < min_len && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut old_end = old.len();
    let mut new_end = new.len();
    while old_end > prefix && new_end > prefix && old[old_end - 1] == new[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    if prefix > 0 && is_high_surrogate(old[prefix - 1]) {
        prefix -= 1;
    }
    if old_end < old.len() && is_low_surrogate(old[old_end]) {
        old_end += 1;
        new_end = (new_end + 1).min(new.len());
    }
    let old_text = String::from_utf16_lossy(old);
    let rep_start = utf16_offset_to_byte(&old_text, prefix);
    let rep_end = utf16_offset_to_byte(&old_text, old_end);
    let inserted = String::from_utf16_lossy(&new[prefix..new_end]);
    Some(ImeEvent::Commit {
        text: inserted.into(),
        replace_range: Some(rep_start..rep_end),
    })
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

fn utf16_offset_to_byte(text: &str, utf16_off: usize) -> usize {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if units >= utf16_off {
            return byte_idx;
        }
        units += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_utf16_handles_ascii_cjk_emoji_and_deletion() {
        let old: Vec<u16> = "BTC".encode_utf16().collect();
        let new: Vec<u16> = "BTC😀".encode_utf16().collect();
        let ev = diff_utf16_to_commit(&old, &new).expect("emoji commit");
        assert_eq!(
            ev,
            ImeEvent::Commit {
                text: "😀".into(),
                replace_range: Some(3..3),
            }
        );

        let old2: Vec<u16> = "BTC三沙市".encode_utf16().collect();
        let new2: Vec<u16> = "BTC海口".encode_utf16().collect();
        let ev2 = diff_utf16_to_commit(&old2, &new2).expect("cjk replace");
        assert_eq!(
            ev2,
            ImeEvent::Commit {
                text: "海口".into(),
                replace_range: Some(3..12),
            }
        );

        let ev_none = diff_utf16_to_commit(&old, &old);
        assert!(ev_none.is_none());
    }

    #[test]
    fn tsf_store_lock_composition_and_direct_emoji_emit_once() {
        let core = Rc::new(RefCell::new(StoreCore::new(HWND::default())));
        let store: ITextStoreACP = KytrixTextStore::new(Rc::clone(&core)).into();

        {
            let mut c = core.borrow_mut();
            c.lock_type = TS_LF_READWRITE.0;
            c.lock_start_buffer_utf16 = c.buffer_utf16.clone();
        }
        let emoji: Vec<u16> = "😀".encode_utf16().collect();
        let mut s = 0i32;
        let mut e = 0i32;
        let mut tc = TS_TEXTCHANGE::default();
        unsafe {
            store
                .InsertTextAtSelection(0, &emoji, &mut s, &mut e, &mut tc)
                .expect("insert emoji");
        }
        {
            let mut c = core.borrow_mut();
            c.flush_lock_edits();
            c.lock_type = 0;
        }
        let events = std::mem::take(&mut core.borrow_mut().pending_events);
        assert_eq!(
            events,
            vec![ImeEvent::Commit {
                text: "😀".into(),
                replace_range: Some(0..0),
            }]
        );

        let sink: ITfContextOwnerCompositionSink = store.cast().expect("comp sink");
        {
            let mut c = core.borrow_mut();
            c.lock_type = TS_LF_READWRITE.0;
            c.lock_start_buffer_utf16 = c.buffer_utf16.clone();
        }
        let ok =
            unsafe { sink.OnStartComposition(None::<&ITfCompositionView>) }.expect("start comp");
        assert!(ok.as_bool());
        let pinyin: Vec<u16> = "sansha".encode_utf16().collect();
        unsafe {
            store
                .InsertTextAtSelection(0, &pinyin, &mut s, &mut e, &mut tc)
                .expect("insert preedit");
        }
        {
            let mut c = core.borrow_mut();
            c.flush_lock_edits();
            c.lock_type = 0;
        }
        let preedit_events = std::mem::take(&mut core.borrow_mut().pending_events);
        assert_eq!(preedit_events.len(), 2);
        assert_eq!(preedit_events[0], ImeEvent::Enabled);
        assert!(matches!(
            &preedit_events[1],
            ImeEvent::Preedit(p) if p.text == "sansha"
        ));

        {
            let mut c = core.borrow_mut();
            c.lock_type = TS_LF_READWRITE.0;
            c.lock_start_buffer_utf16 = c.buffer_utf16.clone();
        }
        let zh: Vec<u16> = "三沙市".encode_utf16().collect();
        unsafe {
            let _ = store.SetText(0, 2, 8, &zh).expect("commit text");
            sink.OnEndComposition(None::<&ITfCompositionView>)
                .expect("end comp");
        }
        {
            let mut c = core.borrow_mut();
            c.flush_lock_edits();
            c.lock_type = 0;
        }
        let commit_events = std::mem::take(&mut core.borrow_mut().pending_events);
        assert_eq!(
            commit_events,
            vec![ImeEvent::Commit {
                text: "三沙市".into(),
                replace_range: Some(4..4),
            }]
        );
    }
}

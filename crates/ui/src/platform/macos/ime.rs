use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSEvent,
    NSEventModifierFlags, NSEventType, NSMarkedClauseSegmentAttributeName, NSTextInputClient,
    NSUnderlineColorAttributeName, NSUnderlineStyle, NSUnderlineStyleAttributeName, NSView,
    NSWindow,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSNumber,
    NSObjectProtocol, NSPoint, NSRange, NSRangePointer, NSRect, NSSize, NSString, NSUInteger,
};
use parking_lot::Mutex;
use smallvec::SmallVec;

use crate::{
    event::{
        Appearance, EditorImeSnapshot, ImeClause, ImeClauseKind, ImeEvent, ImePreedit, InputKind,
        KeyCode, KeyState, Modifiers,
    },
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::macos::{
        a11y::MacOsA11yAdapter,
        chrome::{flip_cocoa_y, flip_rect_to_cocoa, perform_titlebar_double_click},
        cursor::MacOsCursorBank,
        window::reveal_window,
    },
    style::Cursor,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImeSyncOutcome {
    pub should_discard_marked: bool,
    pub should_invalidate_coords: bool,
}

pub enum MacOsImeAction {
    SetMarkedText {
        text: String,
        sel_loc_utf16: usize,
        sel_len_utf16: usize,
        replace_range_utf16: Option<(usize, usize)>,
        clauses: SmallVec<[ImeClause; 4]>,
    },
    UnmarkText,
    InsertText {
        text: String,
        replace_range_utf16: Option<(usize, usize)>,
    },
    CommandSelector {
        selector: String,
        key_code: u16,
        repeat: bool,
        modifiers: Modifiers,
    },
}

#[derive(Default)]
pub struct MacOsImeState {
    pub active: bool,
    pub editor_id: Option<u64>,
    pub marked_text: String,
    pub selected_utf16: (usize, usize),
    pub last_snapshot: Option<EditorImeSnapshot>,
    pub last_caret_rect: Option<LogicalRect>,
}

impl MacOsImeState {
    pub fn apply_action(&mut self, action: MacOsImeAction) -> InputKind {
        match action {
            MacOsImeAction::SetMarkedText {
                text,
                sel_loc_utf16,
                sel_len_utf16,
                replace_range_utf16,
                clauses,
            } => InputKind::Ime(self.set_marked_text(
                &text,
                sel_loc_utf16,
                sel_len_utf16,
                replace_range_utf16,
                clauses,
            )),
            MacOsImeAction::UnmarkText => InputKind::Ime(self.unmark_text()),
            MacOsImeAction::InsertText {
                text,
                replace_range_utf16,
            } => InputKind::Ime(self.insert_text(&text, replace_range_utf16)),
            MacOsImeAction::CommandSelector {
                selector,
                key_code,
                repeat,
                modifiers,
            } => translate_command_selector(&selector, key_code, repeat, modifiers),
        }
    }

    pub fn sync_snapshot(&mut self, snapshot: Option<&EditorImeSnapshot>) -> ImeSyncOutcome {
        let next_id = snapshot.map(|s| s.editor_id);
        let switched = self.editor_id.is_some() && self.editor_id != next_id;
        let was_marked = self.has_marked_text();
        let should_discard_marked = was_marked && (switched || snapshot.is_none());
        if switched || snapshot.is_none() {
            self.marked_text.clear();
            self.selected_utf16 = (0, 0);
        }
        self.editor_id = next_id;
        let next_caret = snapshot.map(|s| s.caret_rect);
        let caret_changed = self.last_caret_rect != next_caret;
        self.last_caret_rect = next_caret;
        self.active = snapshot.is_some();
        self.last_snapshot = snapshot.cloned();
        ImeSyncOutcome {
            should_discard_marked,
            should_invalidate_coords: self.active && caret_changed,
        }
    }

    pub fn discard_marked_text(&mut self) -> Option<ImeEvent> {
        if self.has_marked_text() {
            Some(self.unmark_text())
        } else {
            None
        }
    }

    fn resolve_replace_range(
        &self,
        replace_range_utf16: Option<(usize, usize)>,
    ) -> Option<Range<usize>> {
        let (loc, len) = replace_range_utf16?;
        let base = self.last_snapshot.as_ref().map_or("", |s| s.text.as_str());
        let start = utf16_to_byte(base, loc);
        let end = utf16_to_byte(base, loc.saturating_add(len));
        Some(start..end)
    }

    pub fn set_marked_text(
        &mut self,
        text: &str,
        sel_loc_utf16: usize,
        sel_len_utf16: usize,
        replace_range_utf16: Option<(usize, usize)>,
        mut clauses: SmallVec<[ImeClause; 4]>,
    ) -> ImeEvent {
        self.marked_text.clear();
        self.marked_text.push_str(text);
        self.selected_utf16 = (sel_loc_utf16, sel_len_utf16);
        let start = utf16_to_byte(text, sel_loc_utf16);
        let end = utf16_to_byte(text, sel_loc_utf16.saturating_add(sel_len_utf16));
        if clauses.is_empty() && !text.is_empty() {
            clauses.push(ImeClause {
                range: 0..text.len(),
                kind: ImeClauseKind::Target,
            });
        }
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: text.into(),
            cursor: Some(start..end),
            clauses,
            replace_range: self.resolve_replace_range(replace_range_utf16),
        }))
    }

    pub fn unmark_text(&mut self) -> ImeEvent {
        self.marked_text.clear();
        self.selected_utf16 = (0, 0);
        ImeEvent::Cancel
    }

    pub fn insert_text(
        &mut self,
        text: &str,
        replace_range_utf16: Option<(usize, usize)>,
    ) -> ImeEvent {
        self.marked_text.clear();
        self.selected_utf16 = (0, 0);
        ImeEvent::Commit {
            text: text.into(),
            replace_range: self.resolve_replace_range(replace_range_utf16),
        }
    }

    pub fn has_marked_text(&self) -> bool {
        self.marked_range_utf16().is_some()
    }

    pub fn marked_range_utf16(&self) -> Option<(usize, usize)> {
        let len = self.marked_text.encode_utf16().count();
        (len > 0).then_some((0, len))
    }

    pub fn attributed_substring_range(
        &self,
        loc_utf16: usize,
        len_utf16: usize,
    ) -> Option<(&str, usize, usize)> {
        let source = if self.has_marked_text() {
            self.marked_text.as_str()
        } else {
            self.last_snapshot.as_ref()?.text.as_str()
        };
        let total_utf16 = source.encode_utf16().count();
        let clamped_loc = loc_utf16.min(total_utf16);
        let clamped_end = clamped_loc.saturating_add(len_utf16).min(total_utf16);
        let start_b = utf16_to_byte(source, clamped_loc);
        let end_b = utf16_to_byte(source, clamped_end);
        if end_b <= start_b {
            return None;
        }
        let actual_loc = source[..start_b].encode_utf16().count();
        let actual_len = source[start_b..end_b].encode_utf16().count();
        Some((&source[start_b..end_b], actual_loc, actual_len))
    }

    pub fn character_index_for_point_in_view(&self, view_pt: LogicalPoint) -> usize {
        let Some(snap) = self.last_snapshot.as_ref() else {
            return NSNotFound as usize;
        };
        let caret = snap.caret_rect;
        let y_min = caret.origin.y.0 - 8.0;
        let y_max = caret.origin.y.0 + caret.size.height.0.max(16.0) + 8.0;
        if view_pt.y.0 < y_min || view_pt.y.0 > y_max {
            return NSNotFound as usize;
        }
        let source = if self.has_marked_text() {
            self.marked_text.as_str()
        } else {
            snap.text.as_str()
        };
        let max_idx = source.encode_utf16().count();
        if view_pt.x.0 <= caret.origin.x.0 {
            0
        } else {
            max_idx
        }
    }

    pub fn candidate_rect_cocoa(&self, window_size: LogicalSize) -> (f64, f64, f64, f64) {
        let r = self
            .last_snapshot
            .as_ref()
            .map_or(LogicalRect::ZERO, |s| s.caret_rect);
        flip_rect_to_cocoa(
            r.origin.x.0,
            r.origin.y.0,
            r.size.width.0,
            r.size.height.0,
            window_size,
        )
    }
}

pub fn utf16_to_byte(text: &str, utf16_offset: usize) -> usize {
    let mut acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if acc >= utf16_offset {
            return byte_idx;
        }
        acc += ch.len_utf16();
    }
    text.len()
}

pub(crate) fn classify_underline_clause_kind(
    underline_style: Option<isize>,
    has_clause_segment: bool,
) -> ImeClauseKind {
    if underline_style.is_some_and(|v| v >= NSUnderlineStyle::Thick.0) {
        ImeClauseKind::Target
    } else if has_clause_segment || underline_style.is_some_and(|v| v > 0) {
        ImeClauseKind::Converted
    } else {
        ImeClauseKind::Raw
    }
}

pub(crate) fn normalize_replacement_range(range: NSRange) -> Option<(usize, usize)> {
    (range.location != NSNotFound as usize).then_some((range.location, range.length))
}

pub(crate) fn extract_ns_text_and_clauses(obj: &AnyObject) -> (String, SmallVec<[ImeClause; 4]>) {
    if let Some(s) = obj.downcast_ref::<NSString>() {
        return (s.to_string(), SmallVec::new());
    }
    if let Some(attr) = obj.downcast_ref::<NSAttributedString>() {
        let text = attr.string().to_string();
        let total_u16 = attr.length();
        let mut clauses = SmallVec::new();
        let mut idx = 0usize;
        while idx < total_u16 {
            let mut eff = NSRange::new(0, 0);
            let dict = unsafe { attr.attributesAtIndex_effectiveRange(idx, &mut eff) };
            let end_u16 = eff.location.saturating_add(eff.length).min(total_u16);
            let start_b = utf16_to_byte(&text, eff.location);
            let end_b = utf16_to_byte(&text, end_u16);
            let underline_val = unsafe {
                dict.objectForKey(NSUnderlineStyleAttributeName)
                    .and_then(|v| v.downcast_ref::<NSNumber>().map(|n| n.integerValue()))
            };
            let has_seg = unsafe {
                dict.objectForKey(NSMarkedClauseSegmentAttributeName)
                    .is_some()
            };
            if start_b < end_b && (underline_val.is_some() || has_seg) {
                clauses.push(ImeClause {
                    range: start_b..end_b,
                    kind: classify_underline_clause_kind(underline_val, has_seg),
                });
            }
            idx = end_u16.max(idx + 1);
        }
        return (text, clauses);
    }
    (String::new(), SmallVec::new())
}

pub fn translate_command_selector(
    selector: &str,
    key_code: u16,
    repeat: bool,
    modifiers: Modifiers,
) -> InputKind {
    let (code, mods) = match selector {
        "deleteBackward:" | "deleteBackwardByDecomposingPreviousCharacter:" => {
            (KeyCode::Backspace, modifiers)
        }
        "deleteWordBackward:" => (KeyCode::Backspace, modifiers | Modifiers::CTRL),
        "deleteToBeginningOfLine:" => (KeyCode::Backspace, modifiers | Modifiers::META),
        "deleteForward:" => (KeyCode::Delete, modifiers),
        "deleteWordForward:" => (KeyCode::Delete, modifiers | Modifiers::CTRL),
        "deleteToEndOfLine:" => (KeyCode::Delete, modifiers | Modifiers::META),
        "insertNewline:" | "insertNewlineIgnoringFieldEditor:" | "insertLineBreak:" => {
            (KeyCode::Enter, modifiers)
        }
        "insertTab:" => (KeyCode::Tab, modifiers),
        "insertBacktab:" => (KeyCode::Tab, modifiers | Modifiers::SHIFT),
        "cancelOperation:" => (KeyCode::Escape, modifiers),
        "moveLeft:" => (KeyCode::ArrowLeft, modifiers),
        "moveLeftAndModifySelection:" => (KeyCode::ArrowLeft, modifiers | Modifiers::SHIFT),
        "moveWordLeft:" => (KeyCode::ArrowLeft, modifiers | Modifiers::CTRL),
        "moveWordLeftAndModifySelection:" => (
            KeyCode::ArrowLeft,
            modifiers | Modifiers::CTRL | Modifiers::SHIFT,
        ),
        "moveRight:" => (KeyCode::ArrowRight, modifiers),
        "moveRightAndModifySelection:" => (KeyCode::ArrowRight, modifiers | Modifiers::SHIFT),
        "moveWordRight:" => (KeyCode::ArrowRight, modifiers | Modifiers::CTRL),
        "moveWordRightAndModifySelection:" => (
            KeyCode::ArrowRight,
            modifiers | Modifiers::CTRL | Modifiers::SHIFT,
        ),
        "moveUp:" => (KeyCode::ArrowUp, modifiers),
        "moveUpAndModifySelection:" => (KeyCode::ArrowUp, modifiers | Modifiers::SHIFT),
        "moveDown:" => (KeyCode::ArrowDown, modifiers),
        "moveDownAndModifySelection:" => (KeyCode::ArrowDown, modifiers | Modifiers::SHIFT),
        "moveToBeginningOfLine:"
        | "moveToLeftEndOfLine:"
        | "moveToBeginningOfDocument:"
        | "scrollToBeginningOfDocument:" => (KeyCode::Home, modifiers),
        "moveToBeginningOfLineAndModifySelection:"
        | "moveToLeftEndOfLineAndModifySelection:"
        | "moveToBeginningOfDocumentAndModifySelection:" => {
            (KeyCode::Home, modifiers | Modifiers::SHIFT)
        }
        "moveToEndOfLine:"
        | "moveToRightEndOfLine:"
        | "moveToEndOfDocument:"
        | "scrollToEndOfDocument:" => (KeyCode::End, modifiers),
        "moveToEndOfLineAndModifySelection:"
        | "moveToRightEndOfLineAndModifySelection:"
        | "moveToEndOfDocumentAndModifySelection:" => (KeyCode::End, modifiers | Modifiers::SHIFT),
        "pageUp:" | "scrollPageUp:" => (KeyCode::PageUp, modifiers),
        "pageUpAndModifySelection:" => (KeyCode::PageUp, modifiers | Modifiers::SHIFT),
        "pageDown:" | "scrollPageDown:" => (KeyCode::PageDown, modifiers),
        "pageDownAndModifySelection:" => (KeyCode::PageDown, modifiers | Modifiers::SHIFT),
        "selectAll:" => (KeyCode::KeyA, modifiers | Modifiers::META),
        _ => (translate_macos_keycode(key_code), modifiers),
    };
    InputKind::Key {
        code,
        state: KeyState::Down,
        repeat,
        text: None,
        modifiers: mods,
    }
}

pub(crate) fn is_system_menu_equivalent(code: KeyCode, modifiers: Modifiers) -> bool {
    modifiers.contains(Modifiers::META)
        && !modifiers.contains(Modifiers::CTRL)
        && !modifiers.contains(Modifiers::ALT)
        && !modifiers.contains(Modifiers::SHIFT)
        && matches!(code, KeyCode::KeyQ | KeyCode::KeyH | KeyCode::KeyM)
}

pub(crate) fn translate_macos_modifiers(flags: NSEventModifierFlags) -> Modifiers {
    let mut out = Modifiers::empty();
    if flags.contains(NSEventModifierFlags::Shift) {
        out |= Modifiers::SHIFT;
    }
    if flags.contains(NSEventModifierFlags::Control) {
        out |= Modifiers::CTRL;
    }
    if flags.contains(NSEventModifierFlags::Option) {
        out |= Modifiers::ALT;
    }
    if flags.contains(NSEventModifierFlags::Command) {
        out |= Modifiers::META;
    }
    out
}

pub(crate) fn translate_macos_keycode(code: u16) -> KeyCode {
    use KeyCode::*;
    match code {
        0 => KeyA,
        1 => KeyS,
        2 => KeyD,
        3 => KeyF,
        4 => KeyH,
        5 => KeyG,
        6 => KeyZ,
        7 => KeyX,
        8 => KeyC,
        9 => KeyV,
        11 => KeyB,
        12 => KeyQ,
        13 => KeyW,
        14 => KeyE,
        15 => KeyR,
        16 => KeyY,
        17 => KeyT,
        18 => Digit1,
        19 => Digit2,
        20 => Digit3,
        21 => Digit4,
        22 => Digit6,
        23 => Digit5,
        24 | 81 => Equal,
        25 => Digit9,
        26 => Digit7,
        27 | 78 => Minus,
        28 => Digit8,
        29 => Digit0,
        30 => BracketRight,
        31 => KeyO,
        32 => KeyU,
        33 => BracketLeft,
        34 => KeyI,
        35 => KeyP,
        36 | 76 => Enter,
        37 => KeyL,
        38 => KeyJ,
        39 => Quote,
        40 => KeyK,
        41 => Semicolon,
        42 => Backslash,
        43 => Comma,
        44 | 75 => Slash,
        45 => KeyN,
        46 => KeyM,
        47 | 65 => Period,
        48 => Tab,
        49 => Space,
        50 => Backquote,
        51 => Backspace,
        53 => Escape,
        54 => MetaRight,
        55 => MetaLeft,
        56 => ShiftLeft,
        58 => AltLeft,
        59 => ControlLeft,
        60 => ShiftRight,
        61 => AltRight,
        62 => ControlRight,
        67 => Unknown(67),
        69 => Unknown(69),
        71 => Delete,
        82 => Digit0,
        83 => Digit1,
        84 => Digit2,
        85 => Digit3,
        86 => Digit4,
        87 => Digit5,
        88 => Digit6,
        89 => Digit7,
        91 => Digit8,
        92 => Digit9,
        96 => F5,
        97 => F6,
        98 => F7,
        99 => F3,
        100 => F8,
        101 => F9,
        103 => F11,
        109 => F10,
        111 => F12,
        114 => Insert,
        115 => Home,
        116 => PageUp,
        117 => Delete,
        118 => F4,
        119 => End,
        120 => F2,
        121 => PageDown,
        122 => F1,
        123 => ArrowLeft,
        124 => ArrowRight,
        125 => ArrowDown,
        126 => ArrowUp,
        other => Unknown(other as u32),
    }
}

pub(crate) fn should_bypass_interpret_key_events(
    ime_active: bool,
    has_marked_text: bool,
    modifiers: Modifiers,
) -> bool {
    ime_active
        && !has_marked_text
        && (modifiers.contains(Modifiers::META) || modifiers.contains(Modifiers::CTRL))
}

pub(crate) fn record_command_held_key(
    held: &mut Vec<KeyCode>,
    code: KeyCode,
    down: bool,
    modifiers: Modifiers,
) {
    if down {
        if modifiers.contains(Modifiers::META)
            && !matches!(code, KeyCode::MetaLeft | KeyCode::MetaRight)
            && !held.contains(&code)
        {
            held.push(code);
        }
    } else {
        held.retain(|&k| k != code);
    }
}

pub(crate) fn release_command_held_keys(
    held: &mut Vec<KeyCode>,
    modifiers: Modifiers,
    out: &mut Vec<InputKind>,
) {
    for code in held.drain(..) {
        out.push(InputKind::Key {
            code,
            state: KeyState::Up,
            repeat: false,
            text: None,
            modifiers,
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingTitlebarDrag {
    DoubleClick { resizable: bool },
    WindowDrag,
}

pub(crate) fn handle_view_mouse_down_with(
    window: &NSWindow,
    event: &NSEvent,
    action: Option<PendingTitlebarDrag>,
    is_key: bool,
    activate_window: &mut dyn FnMut(&NSWindow),
) {
    if !event
        .modifierFlags()
        .contains(NSEventModifierFlags::Command)
        && !is_key
    {
        activate_window(window);
    }
    match action {
        Some(PendingTitlebarDrag::DoubleClick { resizable }) => {
            perform_titlebar_double_click(window, resizable);
        }
        Some(PendingTitlebarDrag::WindowDrag) => {
            if event.windowNumber() != 0 {
                window.performWindowDragWithEvent(event);
            }
        }
        None => {}
    }
}

pub(crate) struct MacOsViewIvars {
    pub ime: Arc<Mutex<MacOsImeState>>,
    pub ime_actions: Arc<Mutex<Vec<MacOsImeAction>>>,
    pub view_events: Arc<Mutex<Vec<InputKind>>>,
    pub window_size: Arc<Mutex<LogicalSize>>,
    pub modifiers: Arc<Mutex<Modifiers>>,
    pub pending_key_ctx: Arc<Mutex<Option<(u16, bool, Modifiers)>>>,
    pub cursor_state: Arc<Mutex<(Cursor, ScaleFactor)>>,
    pub cursor_bank: Rc<RefCell<MacOsCursorBank>>,
    pub pointer_inside: Arc<AtomicBool>,
    pub command_held_keys: Arc<Mutex<Vec<KeyCode>>>,
    pub last_appearance: Arc<Mutex<Option<Appearance>>>,
    pub a11y: Rc<RefCell<Option<MacOsA11yAdapter>>>,
    pub pending_titlebar_drag: Rc<Cell<Option<PendingTitlebarDrag>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MacOsViewIvars]
    pub(crate) struct KytrixView;

    unsafe impl NSObjectProtocol for KytrixView {}

    unsafe impl NSTextInputClient for KytrixView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, replacement_range: NSRange) {
            let (text, _) = extract_ns_text_and_clauses(string);
            {
                let mut ime = self.ivars().ime.lock();
                ime.marked_text.clear();
                ime.selected_utf16 = (0, 0);
            }
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::InsertText {
                    text,
                    replace_range_utf16: normalize_replacement_range(replacement_range),
                });
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, selector: Sel) {
            let (key_code, repeat, modifiers) = (*self.ivars().pending_key_ctx.lock())
                .unwrap_or_else(|| (0, false, *self.ivars().modifiers.lock()));
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::CommandSelector {
                    selector: selector.name().to_string_lossy().into_owned(),
                    key_code,
                    repeat,
                    modifiers,
                });
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(
            &self,
            string: &AnyObject,
            selected_range: NSRange,
            replacement_range: NSRange,
        ) {
            let (text, clauses) = extract_ns_text_and_clauses(string);
            {
                let mut ime = self.ivars().ime.lock();
                ime.marked_text.clear();
                ime.marked_text.push_str(&text);
                ime.selected_utf16 = (selected_range.location, selected_range.length);
            }
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::SetMarkedText {
                    text,
                    sel_loc_utf16: selected_range.location,
                    sel_len_utf16: selected_range.length,
                    replace_range_utf16: normalize_replacement_range(replacement_range),
                    clauses,
                });
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            {
                let mut ime = self.ivars().ime.lock();
                ime.marked_text.clear();
                ime.selected_utf16 = (0, 0);
            }
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::UnmarkText);
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            let (loc, len) = self.ivars().ime.lock().selected_utf16;
            NSRange::new(loc, len)
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            self.ivars()
                .ime
                .lock()
                .marked_range_utf16()
                .map_or(NSRange::new(NSNotFound as usize, 0), |(loc, len)| {
                    NSRange::new(loc, len)
                })
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            self.ivars().ime.lock().has_marked_text()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn attributed_substring(
            &self,
            range: NSRange,
            actual_range: NSRangePointer,
        ) -> Option<Retained<NSAttributedString>> {
            attributed_substring_impl(self, range, actual_range)
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes_for_marked_text(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            unsafe {
                NSArray::from_slice(&[
                    NSMarkedClauseSegmentAttributeName,
                    NSUnderlineStyleAttributeName,
                    NSUnderlineColorAttributeName,
                ])
            }
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect_for_character_range(
            &self,
            _range: NSRange,
            actual_range: NSRangePointer,
        ) -> NSRect {
            if !actual_range.is_null() {
                let marked = self.ivars().ime.lock().marked_range_utf16();
                let r = marked.map_or(NSRange::new(0, 0), |(loc, len)| NSRange::new(loc, len));
                unsafe {
                    *actual_range = r;
                }
            }
            let size = *self.ivars().window_size.lock();
            let (x, y, w, h) = self.ivars().ime.lock().candidate_rect_cocoa(size);
            let view_rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
            let win_rect = self.convertRect_toView(view_rect, None);
            if let Some(win) = self.window() {
                win.convertRectToScreen(win_rect)
            } else {
                win_rect
            }
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index_for_point(&self, point: NSPoint) -> NSUInteger {
            let size = *self.ivars().window_size.lock();
            let view_pt = if let Some(win) = self.window() {
                let win_rect = win.convertRectFromScreen(NSRect::new(point, NSSize::new(0.0, 0.0)));
                let local_pt = self.convertPoint_fromView(win_rect.origin, None);
                LogicalPoint::new(
                    px(local_pt.x as f32),
                    px(flip_cocoa_y(local_pt.y, f64::from(size.height.0))),
                )
            } else {
                LogicalPoint::new(
                    px(point.x as f32),
                    px(flip_cocoa_y(point.y, f64::from(size.height.0))),
                )
            };
            self.ivars()
                .ime
                .lock()
                .character_index_for_point_in_view(view_pt)
        }
    }

    impl KytrixView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let action = self.ivars().pending_titlebar_drag.take();
            if let Some(window) = self.window() {
                handle_view_mouse_down_with(
                    &window,
                    event,
                    action,
                    window.isKeyWindow(),
                    &mut reveal_window,
                );
            }
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            perform_key_equivalent_impl(self, event)
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            let size = *self.ivars().window_size.lock();
            let pt_cocoa = event.locationInWindow();
            let position = LogicalPoint::new(
                px(pt_cocoa.x as f32),
                px(flip_cocoa_y(pt_cocoa.y, f64::from(size.height.0))),
            );
            let modifiers = translate_macos_modifiers(event.modifierFlags());
            if !self.ivars().pointer_inside.swap(true, Ordering::AcqRel) {
                self.ivars().view_events.lock().push(InputKind::PointerEnter {
                    position,
                    modifiers,
                });
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            if self.ivars().pointer_inside.swap(false, Ordering::AcqRel) {
                self.ivars().view_events.lock().push(InputKind::PointerLeave);
            }
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _event: &NSEvent) {
            let (cursor, scale) = *self.ivars().cursor_state.lock();
            self.ivars().cursor_bank.borrow_mut().apply(cursor, scale);
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let (cursor, scale) = *self.ivars().cursor_state.lock();
            let ns_cursor = self.ivars().cursor_bank.borrow_mut().resolve(cursor, scale);
            self.addCursorRect_cursor(self.bounds(), &ns_cursor);
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            let appearance = self.effectiveAppearance();
            let dark = unsafe {
                let names = NSArray::from_slice(&[NSAppearanceNameDarkAqua, NSAppearanceNameAqua]);
                appearance
                    .bestMatchFromAppearancesWithNames(&names)
                    .is_some_and(|matched| &*matched == NSAppearanceNameDarkAqua)
            };
            let next = if dark {
                Appearance::Dark
            } else {
                Appearance::Light
            };
            let mut last = self.ivars().last_appearance.lock();
            if *last != Some(next) {
                *last = Some(next);
                self.ivars()
                    .view_events
                    .lock()
                    .push(InputKind::AppearanceChanged(next));
            }
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            false
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray>> {
            self.ivars()
                .a11y
                .borrow_mut()
                .as_mut()
                .and_then(MacOsA11yAdapter::view_children)
        }

        #[unsafe(method_id(accessibilityFocusedUIElement))]
        fn accessibility_focused_ui_element(&self) -> Option<Retained<AnyObject>> {
            self.ivars()
                .a11y
                .borrow_mut()
                .as_mut()
                .and_then(MacOsA11yAdapter::focused_ui_element)
        }

        #[unsafe(method_id(accessibilityHitTest:))]
        fn accessibility_hit_test(&self, point: NSPoint) -> Option<Retained<AnyObject>> {
            self.ivars()
                .a11y
                .borrow_mut()
                .as_mut()
                .and_then(|a| a.hit_test(point))
        }
    }
);

fn attributed_substring_impl(
    view: &KytrixView,
    range: NSRange,
    actual_range: NSRangePointer,
) -> Option<Retained<NSAttributedString>> {
    let ime = view.ivars().ime.lock();
    let (slice, loc, len) = ime.attributed_substring_range(range.location, range.length)?;
    if !actual_range.is_null() {
        unsafe {
            *actual_range = NSRange::new(loc, len);
        }
    }
    let ns = NSString::from_str(slice);
    Some(NSAttributedString::from_nsstring(&ns))
}

fn perform_key_equivalent_impl(view: &KytrixView, event: &NSEvent) -> bool {
    if event.r#type() != NSEventType::KeyDown {
        return false;
    }
    let code = translate_macos_keycode(event.keyCode());
    let modifiers = translate_macos_modifiers(event.modifierFlags());
    if is_system_menu_equivalent(code, modifiers) {
        return false;
    }
    if !modifiers.contains(Modifiers::META) && !modifiers.contains(Modifiers::CTRL) {
        return false;
    }
    *view.ivars().modifiers.lock() = modifiers;
    record_command_held_key(
        &mut view.ivars().command_held_keys.lock(),
        code,
        true,
        modifiers,
    );
    view.ivars().view_events.lock().push(InputKind::Key {
        code,
        state: KeyState::Down,
        repeat: event.isARepeat(),
        text: None,
        modifiers,
    });
    true
}

pub(crate) fn create_kytrix_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    ivars: MacOsViewIvars,
) -> Retained<KytrixView> {
    let alloc = mtm.alloc::<KytrixView>().set_ivars(ivars);
    unsafe { msg_send![super(alloc), initWithFrame: frame] }
}

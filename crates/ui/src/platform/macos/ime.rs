use std::sync::Arc;

use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
};
use objc2_app_kit::{NSTextInputClient, NSView};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound,
    NSObjectProtocol, NSPoint, NSRange, NSRangePointer, NSRect, NSSize, NSString, NSUInteger,
};
use parking_lot::Mutex;
use smallvec::SmallVec;

use crate::{
    event::{
        EditorImeSnapshot, ImeClause, ImeClauseKind, ImeEvent, ImePreedit, InputKind, KeyCode,
        KeyState, Modifiers,
    },
    math::LogicalSize,
    platform::macos::chrome::flip_rect_to_cocoa,
};

#[derive(Clone, Debug)]
pub enum MacOsImeAction {
    SetMarkedText {
        text: String,
        sel_loc_utf16: usize,
        sel_len_utf16: usize,
    },
    UnmarkText,
    InsertText(String),
    CommandSelector {
        selector: String,
        modifiers: Modifiers,
    },
}

#[derive(Clone, Debug, Default)]
pub struct MacOsImeState {
    pub active: bool,
    pub editor_id: Option<u64>,
    pub marked_text: String,
    pub selected_utf16: (usize, usize),
    pub last_snapshot: Option<EditorImeSnapshot>,
}

impl MacOsImeState {
    pub fn apply_action(&mut self, action: MacOsImeAction) -> Option<InputKind> {
        match action {
            MacOsImeAction::SetMarkedText {
                text,
                sel_loc_utf16,
                sel_len_utf16,
            } => Some(InputKind::Ime(self.set_marked_text(
                &text,
                sel_loc_utf16,
                sel_len_utf16,
            ))),
            MacOsImeAction::UnmarkText => Some(InputKind::Ime(self.unmark_text())),
            MacOsImeAction::InsertText(text) => Some(InputKind::Ime(self.insert_text(&text))),
            MacOsImeAction::CommandSelector {
                selector,
                modifiers,
            } => translate_command_selector(&selector, modifiers),
        }
    }

    pub fn sync_snapshot(&mut self, snapshot: Option<&EditorImeSnapshot>) -> bool {
        let next_id = snapshot.map(|s| s.editor_id);
        let switched = self.editor_id != next_id;
        if switched {
            self.marked_text.clear();
            self.selected_utf16 = (0, 0);
            self.editor_id = next_id;
        }
        self.active = snapshot.is_some();
        self.last_snapshot = snapshot.cloned();
        switched
    }

    pub fn set_marked_text(
        &mut self,
        text: &str,
        sel_loc_utf16: usize,
        sel_len_utf16: usize,
    ) -> ImeEvent {
        self.marked_text.clear();
        self.marked_text.push_str(text);
        self.selected_utf16 = (sel_loc_utf16, sel_len_utf16);
        let start = utf16_to_byte(text, sel_loc_utf16);
        let end = utf16_to_byte(text, sel_loc_utf16.saturating_add(sel_len_utf16));
        let mut clauses = SmallVec::new();
        if !text.is_empty() {
            clauses.push(ImeClause {
                range: 0..text.len(),
                kind: ImeClauseKind::Target,
            });
        }
        ImeEvent::Preedit(Box::new(ImePreedit {
            text: text.into(),
            cursor: Some(start..end),
            clauses,
            replace_range: None,
        }))
    }

    pub fn unmark_text(&mut self) -> ImeEvent {
        self.marked_text.clear();
        self.selected_utf16 = (0, 0);
        ImeEvent::Cancel
    }

    pub fn insert_text(&mut self, text: &str) -> ImeEvent {
        self.marked_text.clear();
        self.selected_utf16 = (0, 0);
        ImeEvent::Commit {
            text: text.into(),
            replace_range: None,
        }
    }

    pub fn has_marked_text(&self) -> bool {
        self.marked_range_utf16().is_some()
    }

    pub fn marked_range_utf16(&self) -> Option<(usize, usize)> {
        let len = self.marked_text.encode_utf16().count();
        (len > 0).then_some((0, len))
    }

    pub fn candidate_rect_cocoa(&self, window_size: LogicalSize) -> (f64, f64, f64, f64) {
        let r = self
            .last_snapshot
            .as_ref()
            .map_or(crate::math::LogicalRect::ZERO, |s| s.caret_rect);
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

pub fn translate_command_selector(selector: &str, modifiers: Modifiers) -> Option<InputKind> {
    let (code, mods) = match selector {
        "deleteBackward:" | "deleteBackwardByDecomposingPreviousCharacter:" => {
            (KeyCode::Backspace, modifiers)
        }
        "deleteForward:" => (KeyCode::Delete, modifiers),
        "insertNewline:" | "insertNewlineIgnoringFieldEditor:" => (KeyCode::Enter, modifiers),
        "insertTab:" => (KeyCode::Tab, modifiers),
        "insertBacktab:" => (KeyCode::Tab, modifiers | Modifiers::SHIFT),
        "cancelOperation:" => (KeyCode::Escape, modifiers),
        "moveLeft:" => (KeyCode::ArrowLeft, modifiers),
        "moveLeftAndModifySelection:" => (KeyCode::ArrowLeft, modifiers | Modifiers::SHIFT),
        "moveRight:" => (KeyCode::ArrowRight, modifiers),
        "moveRightAndModifySelection:" => (KeyCode::ArrowRight, modifiers | Modifiers::SHIFT),
        "moveUp:" => (KeyCode::ArrowUp, modifiers),
        "moveUpAndModifySelection:" => (KeyCode::ArrowUp, modifiers | Modifiers::SHIFT),
        "moveDown:" => (KeyCode::ArrowDown, modifiers),
        "moveDownAndModifySelection:" => (KeyCode::ArrowDown, modifiers | Modifiers::SHIFT),
        "moveToBeginningOfLine:" | "moveToBeginningOfDocument:" => (KeyCode::Home, modifiers),
        "moveToEndOfLine:" | "moveToEndOfDocument:" => (KeyCode::End, modifiers),
        "pageUp:" => (KeyCode::PageUp, modifiers),
        "pageDown:" => (KeyCode::PageDown, modifiers),
        _ => return None,
    };
    Some(InputKind::Key {
        code,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: mods,
    })
}

pub(crate) fn extract_ns_text(obj: &AnyObject) -> String {
    if let Some(s) = obj.downcast_ref::<NSString>() {
        s.to_string()
    } else if let Some(a) = obj.downcast_ref::<NSAttributedString>() {
        a.string().to_string()
    } else {
        String::new()
    }
}

pub(crate) struct MacOsViewIvars {
    pub ime: Arc<Mutex<MacOsImeState>>,
    pub ime_actions: Arc<Mutex<Vec<MacOsImeAction>>>,
    pub window_size: Arc<Mutex<LogicalSize>>,
    pub modifiers: Arc<Mutex<Modifiers>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MacOsViewIvars]
    pub(crate) struct KytrixView;

    unsafe impl NSObjectProtocol for KytrixView {}

    unsafe impl NSTextInputClient for KytrixView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, _replacement_range: NSRange) {
            let text = extract_ns_text(string);
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::InsertText(text));
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, selector: Sel) {
            let modifiers = *self.ivars().modifiers.lock();
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::CommandSelector {
                    selector: selector.name().to_string_lossy().into_owned(),
                    modifiers,
                });
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(
            &self,
            string: &AnyObject,
            selected_range: NSRange,
            _replacement_range: NSRange,
        ) {
            let text = extract_ns_text(string);
            self.ivars()
                .ime_actions
                .lock()
                .push(MacOsImeAction::SetMarkedText {
                    text,
                    sel_loc_utf16: selected_range.location,
                    sel_len_utf16: selected_range.length,
                });
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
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
            _range: NSRange,
            _actual_range: NSRangePointer,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes_for_marked_text(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect_for_character_range(
            &self,
            _range: NSRange,
            _actual_range: NSRangePointer,
        ) -> NSRect {
            let size = *self.ivars().window_size.lock();
            let (x, y, w, h) = self.ivars().ime.lock().candidate_rect_cocoa(size);
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index_for_point(&self, _point: NSPoint) -> NSUInteger {
            0
        }
    }
);

impl KytrixView {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        ivars: MacOsViewIvars,
    ) -> Retained<Self> {
        let alloc = mtm.alloc::<Self>().set_ivars(ivars);
        unsafe { msg_send![super(alloc), initWithFrame: frame] }
    }
}

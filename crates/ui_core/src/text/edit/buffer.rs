use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug)]
pub struct TextBuffer {
    buf: Vec<u8>,
    gap_start: usize,
    gap_end: usize,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBuffer {
    pub fn new() -> Self {
        Self::with_capacity(64)
    }

    pub fn with_capacity(cap: usize) -> Self {
        let cap = cap.max(16);
        Self {
            buf: vec![0; cap],
            gap_start: 0,
            gap_end: cap,
        }
    }

    pub fn from_text(text: &str) -> Self {
        let extra = 32;
        let len = text.len();
        let mut buf = vec![0u8; len + extra];
        buf[..len].copy_from_slice(text.as_bytes());
        Self {
            buf,
            gap_start: len,
            gap_end: len + extra,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len() - (self.gap_end - self.gap_start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn to_string_lossless(&self) -> String {
        let mut out = Vec::with_capacity(self.len());
        out.extend_from_slice(&self.buf[..self.gap_start]);
        out.extend_from_slice(&self.buf[self.gap_end..]);
        unsafe { String::from_utf8_unchecked(out) }
    }

    pub fn slice_string(&self, start: usize, end: usize) -> String {
        let lo = self.clamp_char_boundary(start.min(end));
        let hi = self.clamp_char_boundary(start.max(end));
        if lo == hi {
            return String::new();
        }
        let mut out = Vec::with_capacity(hi - lo);
        for i in lo..hi {
            out.push(self.byte_at(i));
        }
        unsafe { String::from_utf8_unchecked(out) }
    }

    pub fn byte_at(&self, index: usize) -> u8 {
        if index < self.gap_start {
            self.buf[index]
        } else {
            self.buf[index + (self.gap_end - self.gap_start)]
        }
    }

    pub fn is_char_boundary(&self, index: usize) -> bool {
        if index == 0 || index == self.len() {
            return true;
        }
        if index > self.len() {
            return false;
        }
        (self.byte_at(index) as i8) >= -0x40
    }

    pub fn clamp_char_boundary(&self, index: usize) -> usize {
        let mut i = index.min(self.len());
        while i > 0 && !self.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn prev_char_boundary(&self, index: usize) -> usize {
        let mut i = self.clamp_char_boundary(index);
        if i == 0 {
            return 0;
        }
        i -= 1;
        while i > 0 && !self.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn next_char_boundary(&self, index: usize) -> usize {
        let len = self.len();
        let mut i = self.clamp_char_boundary(index);
        if i >= len {
            return len;
        }
        i += 1;
        while i < len && !self.is_char_boundary(i) {
            i += 1;
        }
        i
    }

    pub fn grapheme_count(&self) -> usize {
        self.to_string_lossless().graphemes(true).count()
    }

    pub fn clamp_grapheme_boundary(&self, index: usize) -> usize {
        let target = self.clamp_char_boundary(index);
        if target == 0 || target == self.len() {
            return target;
        }
        let text = self.to_string_lossless();
        let mut last = 0usize;
        for (idx, _) in text.grapheme_indices(true) {
            if idx == target {
                return idx;
            }
            if idx > target {
                return last;
            }
            last = idx;
        }
        last
    }

    pub fn prev_grapheme_boundary(&self, index: usize) -> usize {
        let target = self.clamp_char_boundary(index);
        if target == 0 {
            return 0;
        }
        let text = self.to_string_lossless();
        let mut prev = 0usize;
        for (idx, _) in text.grapheme_indices(true) {
            if idx >= target {
                return prev;
            }
            prev = idx;
        }
        prev
    }

    pub fn next_grapheme_boundary(&self, index: usize) -> usize {
        let len = self.len();
        let target = self.clamp_char_boundary(index);
        if target >= len {
            return len;
        }
        let text = self.to_string_lossless();
        for (idx, g) in text.grapheme_indices(true) {
            let end = idx + g.len();
            if end > target {
                return end;
            }
        }
        len
    }

    pub fn line_count(&self) -> usize {
        let mut count = 1usize;
        for i in 0..self.len() {
            if self.byte_at(i) == b'\n' {
                count += 1;
            }
        }
        count
    }

    pub fn line_start_byte(&self, index: usize) -> usize {
        let mut i = self.clamp_char_boundary(index);
        while i > 0 {
            if self.byte_at(i - 1) == b'\n' {
                break;
            }
            i -= 1;
        }
        i
    }

    pub fn line_end_byte(&self, index: usize) -> usize {
        let len = self.len();
        let mut i = self.clamp_char_boundary(index);
        while i < len {
            if self.byte_at(i) == b'\n' {
                break;
            }
            i += 1;
        }
        i
    }

    pub fn prev_word_boundary(&self, index: usize) -> usize {
        let text = self.to_string_lossless();
        let mut pos = self.clamp_char_boundary(index);
        let prefix = &text[..pos];
        let mut chars = prefix.char_indices().rev().peekable();
        while let Some(&(idx, ch)) = chars.peek() {
            if ch.is_whitespace() {
                pos = idx;
                chars.next();
            } else {
                break;
            }
        }
        while let Some(&(idx, ch)) = chars.peek() {
            if !ch.is_whitespace() && !is_word_separator(ch) {
                pos = idx;
                chars.next();
            } else {
                break;
            }
        }
        if pos == self.clamp_char_boundary(index) {
            self.prev_grapheme_boundary(pos)
        } else {
            pos
        }
    }

    pub fn next_word_boundary(&self, index: usize) -> usize {
        let text = self.to_string_lossless();
        let start = self.clamp_char_boundary(index);
        let suffix = &text[start..];
        let mut offset = 0;
        let mut chars = suffix.char_indices().peekable();
        while let Some(&(idx, ch)) = chars.peek() {
            if !ch.is_whitespace() && !is_word_separator(ch) {
                offset = idx + ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        while let Some(&(idx, ch)) = chars.peek() {
            if ch.is_whitespace() {
                offset = idx + ch.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        if offset == 0 {
            self.next_grapheme_boundary(start)
        } else {
            start + offset
        }
    }

    pub fn insert(&mut self, index: usize, text: &str) -> usize {
        if text.is_empty() {
            return self.clamp_char_boundary(index);
        }
        let pos = self.clamp_char_boundary(index);
        self.move_gap(pos);
        self.ensure_gap(text.len());
        let bytes = text.as_bytes();
        self.buf[self.gap_start..self.gap_start + bytes.len()].copy_from_slice(bytes);
        self.gap_start += bytes.len();
        pos + bytes.len()
    }

    pub fn delete_range(&mut self, start: usize, end: usize) -> String {
        let lo = self.clamp_char_boundary(start.min(end));
        let hi = self.clamp_char_boundary(start.max(end));
        if lo == hi {
            return String::new();
        }
        let removed = self.slice_string(lo, hi);
        self.move_gap(lo);
        self.gap_end += hi - lo;
        removed
    }

    pub fn replace_range(&mut self, start: usize, end: usize, text: &str) -> (String, usize) {
        let lo = self.clamp_char_boundary(start.min(end));
        let hi = self.clamp_char_boundary(start.max(end));
        let removed = self.delete_range(lo, hi);
        let new_end = self.insert(lo, text);
        (removed, new_end)
    }

    pub fn byte_to_utf16(&self, byte_index: usize) -> usize {
        let clamped = self.clamp_char_boundary(byte_index);
        let text = self.to_string_lossless();
        text[..clamped].encode_utf16().count()
    }

    pub fn utf16_to_byte(&self, utf16_offset: usize) -> usize {
        let text = self.to_string_lossless();
        let mut units = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            if units >= utf16_offset {
                return byte_idx;
            }
            units += ch.len_utf16();
        }
        text.len()
    }

    pub fn utf16_len(&self) -> usize {
        self.to_string_lossless().encode_utf16().count()
    }

    fn move_gap(&mut self, target: usize) {
        let gap_len = self.gap_end - self.gap_start;
        if target < self.gap_start {
            let count = self.gap_start - target;
            self.buf
                .copy_within(target..self.gap_start, self.gap_end - count);
            self.gap_start = target;
            self.gap_end = target + gap_len;
        } else if target > self.gap_start {
            let count = target - self.gap_start;
            self.buf
                .copy_within(self.gap_end..self.gap_end + count, self.gap_start);
            self.gap_start += count;
            self.gap_end += count;
        }
    }

    fn ensure_gap(&mut self, needed: usize) {
        let gap_len = self.gap_end - self.gap_start;
        if gap_len >= needed {
            return;
        }
        let grow = (needed - gap_len).max(self.buf.len().max(64));
        let suffix_len = self.buf.len() - self.gap_end;
        let old_len = self.buf.len();
        self.buf.resize(old_len + grow, 0);
        let new_gap_end = self.buf.len() - suffix_len;
        self.buf.copy_within(self.gap_end..old_len, new_gap_end);
        self.gap_end = new_gap_end;
    }
}

fn is_word_separator(ch: char) -> bool {
    matches!(
        ch,
        '.' | ','
            | ';'
            | ':'
            | '/'
            | '\\'
            | '-'
            | '+'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '!'
            | '?'
    )
}

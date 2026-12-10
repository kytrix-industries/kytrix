use ahash::AHashSet;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StopPush {
    pub emitted: String,
    pub stopped: bool,
}

#[derive(Clone, Debug)]
struct StopPattern {
    bytes: Vec<u8>,
    lps: Vec<usize>,
    state: usize,
}

impl StopPattern {
    fn new(bytes: Vec<u8>) -> Self {
        let mut lps = vec![0usize; bytes.len()];
        let mut prefix_len = 0usize;
        let mut index = 1usize;
        while index < bytes.len() {
            if bytes[index] == bytes[prefix_len] {
                prefix_len += 1;
                lps[index] = prefix_len;
                index += 1;
            } else if prefix_len > 0 {
                prefix_len = lps[prefix_len - 1];
            } else {
                lps[index] = 0;
                index += 1;
            }
        }
        Self {
            bytes,
            lps,
            state: 0,
        }
    }

    fn advance(&mut self, pending: &[u8], start_index: usize) -> Option<usize> {
        let mut q = self.state;
        for (offset, &byte) in pending[start_index..].iter().enumerate() {
            while q > 0 && byte != self.bytes[q] {
                q = self.lps[q - 1];
            }
            if byte == self.bytes[q] {
                q += 1;
                if q == self.bytes.len() {
                    let match_end = start_index + offset + 1;
                    self.state = 0;
                    return Some(match_end - self.bytes.len());
                }
            }
        }
        self.state = q;
        None
    }
}

#[derive(Clone, Debug)]
pub struct StopDetector {
    patterns: Vec<StopPattern>,
    max_stop_len: usize,
    pending: Vec<u8>,
    stopped: bool,
}

impl StopDetector {
    pub fn new<I, S>(stop_sequences: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut seen = AHashSet::new();
        let mut patterns = Vec::new();
        let mut max_stop_len = 0usize;

        for sequence in stop_sequences {
            let bytes = sequence.as_ref().as_bytes();
            if bytes.is_empty() {
                continue;
            }
            let owned = bytes.to_vec();
            if seen.insert(owned.clone()) {
                max_stop_len = max_stop_len.max(owned.len());
                patterns.push(StopPattern::new(owned));
            }
        }

        Self {
            patterns,
            max_stop_len,
            pending: Vec::with_capacity(max_stop_len.saturating_mul(2)),
            stopped: false,
        }
    }

    pub const fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub const fn max_stop_len(&self) -> usize {
        self.max_stop_len
    }

    pub fn push_bytes(&mut self, chunk: &[u8], out: &mut Vec<u8>) -> bool {
        if self.stopped {
            return true;
        }
        if chunk.is_empty() {
            return false;
        }
        if self.patterns.is_empty() {
            out.extend_from_slice(chunk);
            return false;
        }

        let prev_len = self.pending.len();
        self.pending.extend_from_slice(chunk);

        let mut earliest_match: Option<usize> = None;
        let mut max_holdback = 0usize;

        for pattern in &mut self.patterns {
            if let Some(match_start) = pattern.advance(&self.pending, prev_len) {
                earliest_match = Some(match_start.min(earliest_match.unwrap_or(match_start)));
            } else {
                max_holdback = max_holdback.max(pattern.state);
            }
        }

        if let Some(match_start) = earliest_match {
            out.extend_from_slice(&self.pending[..match_start]);
            self.pending.clear();
            self.stopped = true;
            return true;
        }

        let emit_len = self.pending.len().saturating_sub(max_holdback);
        if emit_len > 0 {
            out.extend_from_slice(&self.pending[..emit_len]);
            let remaining = self.pending.len() - emit_len;
            self.pending.copy_within(emit_len.., 0);
            self.pending.truncate(remaining);
        }

        false
    }

    pub fn finish_bytes(&mut self, out: &mut Vec<u8>) {
        if !self.stopped && !self.pending.is_empty() {
            out.extend_from_slice(&self.pending);
            self.pending.clear();
        }
    }

    pub fn push(&mut self, chunk: &str) -> StopPush {
        let mut emitted_bytes = Vec::with_capacity(chunk.len() + self.pending.len());
        let stopped = self.push_bytes(chunk.as_bytes(), &mut emitted_bytes);
        StopPush {
            emitted: decode_utf8(emitted_bytes),
            stopped,
        }
    }

    pub fn finish(&mut self) -> String {
        let mut emitted_bytes = Vec::with_capacity(self.pending.len());
        self.finish_bytes(&mut emitted_bytes);
        decode_utf8(emitted_bytes)
    }
}

fn decode_utf8(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

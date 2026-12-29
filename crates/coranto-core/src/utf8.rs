/// Incremental UTF-8 decoder buffering incomplete trailing multi-byte sequences
/// across chunk boundaries so characters split across `read()` calls decode cleanly.
#[derive(Debug, Default)]
pub struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, input: &[u8]) -> String {
        if input.is_empty() {
            return String::new();
        }
        let mut combined;
        let slice: &[u8] = if self.pending.is_empty() {
            input
        } else {
            combined = Vec::with_capacity(self.pending.len() + input.len());
            combined.extend_from_slice(&self.pending);
            combined.extend_from_slice(input);
            self.pending.clear();
            &combined
        };

        let mut out = String::new();
        let mut remaining = slice;
        while !remaining.is_empty() {
            match std::str::from_utf8(remaining) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(valid) = std::str::from_utf8(&remaining[..valid_up_to]) {
                            out.push_str(valid);
                        }
                    }
                    match err.error_len() {
                        Some(invalid_len) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            remaining = &remaining[valid_up_to + invalid_len..];
                        }
                        None => {
                            self.pending.extend_from_slice(&remaining[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    /// Decodes at most `remaining_bytes` from `input` combined with any buffered
    /// partial sequence, dropping an incomplete trailing multi-byte character
    /// instead of emitting `U+FFFD`. Clears the internal buffer afterward.
    pub fn push_truncated(&mut self, input: &[u8], remaining_bytes: usize) -> String {
        let mut combined = Vec::with_capacity(self.pending.len().saturating_add(remaining_bytes));
        combined.extend_from_slice(&self.pending);
        let take = remaining_bytes.min(input.len());
        combined.extend_from_slice(&input[..take]);
        self.pending.clear();

        let cut = utf8_safe_prefix_len(&combined);
        let text = if cut > 0 {
            self.push(&combined[..cut])
        } else {
            String::new()
        };
        self.pending.clear();
        text
    }

    /// Discards any buffered incomplete trailing multi-byte bytes.
    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// Flushes any remaining buffered bytes using lossy UTF-8 decoding.
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let leftover = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&leftover).into_owned()
    }
}

/// Returns the longest prefix length of `bytes` that does not end inside an
/// incomplete trailing multi-byte UTF-8 sequence.
pub fn utf8_safe_prefix_len(bytes: &[u8]) -> usize {
    let len = bytes.len();
    let mut idx = len;
    let mut steps = 0;
    while idx > 0 && steps < 4 && (bytes[idx - 1] & 0b1000_0000) != 0 {
        idx -= 1;
        steps += 1;
        let b = bytes[idx];
        if (b & 0b1100_0000) == 0b1100_0000 {
            let width = match b {
                0xC2..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF4 => 4,
                _ => 1,
            };
            if idx + width > len {
                return idx;
            }
            return len;
        }
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_split_multibyte_chars_across_chunks() {
        let mut decoder = Utf8StreamDecoder::new();
        let text = "构建终端✓🚀";
        let mut rebuilt = String::new();
        for chunk in text.as_bytes().chunks(2) {
            rebuilt.push_str(&decoder.push(chunk));
        }
        rebuilt.push_str(&decoder.finish());
        assert_eq!(rebuilt, text);
    }

    #[test]
    fn replaces_invalid_bytes_and_truncates_on_char_boundary() {
        let mut decoder = Utf8StreamDecoder::new();
        assert_eq!(decoder.push(&[b'a', 0xFF, b'b']), "a\u{FFFD}b");
        assert_eq!(decoder.finish(), "");

        let mut trunc = Utf8StreamDecoder::new();
        let cjk = "构".as_bytes();
        assert_eq!(trunc.push(&cjk[..1]), "");
        let mut rest = Vec::from(&cjk[1..]);
        rest.push(b'X');
        assert_eq!(trunc.push_truncated(&rest, 2), "构");
        assert_eq!(trunc.finish(), "");

        let mut trunc_split = Utf8StreamDecoder::new();
        assert_eq!(trunc_split.push_truncated("a构X".as_bytes(), 3), "a");
        assert_eq!(trunc_split.finish(), "");
    }
}

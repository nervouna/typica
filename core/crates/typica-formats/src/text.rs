use crate::error::FormatError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct ByteRange {
    pub start: usize,
    pub end: usize,
}

impl ByteRange {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Utf16Range {
    pub start: usize,
    pub end: usize,
}

impl Utf16Range {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct SpanRange {
    pub utf8: ByteRange,
    pub utf16: Utf16Range,
}

impl SpanRange {
    pub fn new(utf8: ByteRange, utf16: Utf16Range) -> Self {
        Self { utf8, utf16 }
    }

    pub fn shifted(self, delta_utf8: isize, delta_utf16: isize) -> Self {
        Self {
            utf8: ByteRange {
                start: shift_offset(self.utf8.start, delta_utf8),
                end: shift_offset(self.utf8.end, delta_utf8),
            },
            utf16: Utf16Range {
                start: shift_offset(self.utf16.start, delta_utf16),
                end: shift_offset(self.utf16.end, delta_utf16),
            },
        }
    }
}

pub(crate) fn shift_offset(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub(delta.unsigned_abs())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    pub utf8_range: ByteRange,
    pub replacement: String,
}

impl TextEdit {
    pub fn new(start: usize, end: usize, replacement: impl Into<String>) -> Self {
        Self {
            utf8_range: ByteRange::new(start, end),
            replacement: replacement.into(),
        }
    }

    pub fn from_utf16(
        text: &str,
        utf16_start: usize,
        utf16_end: usize,
        replacement: impl Into<String>,
    ) -> Result<Self, FormatError> {
        if utf16_start > utf16_end {
            return Err(FormatError::InvalidMarkdownEdit(
                "utf16 edit start exceeds end".to_owned(),
            ));
        }
        let start = utf16_to_utf8_offset(text, utf16_start)?;
        let end = utf16_to_utf8_offset(text, utf16_end)?;
        Ok(Self {
            utf8_range: ByteRange::new(start, end),
            replacement: replacement.into(),
        })
    }
}

pub fn utf8_to_utf16_offset(text: &str, utf8_offset: usize) -> Result<usize, FormatError> {
    if utf8_offset > text.len() || !text.is_char_boundary(utf8_offset) {
        return Err(FormatError::InvalidMarkdownEdit(format!(
            "utf8 offset {utf8_offset} is not a valid char boundary"
        )));
    }
    Ok(text[..utf8_offset].chars().map(char::len_utf16).sum())
}

pub fn utf16_to_utf8_offset(text: &str, utf16_offset: usize) -> Result<usize, FormatError> {
    if utf16_offset == 0 {
        return Ok(0);
    }
    let mut acc = 0usize;
    for (idx, ch) in text.char_indices() {
        if acc == utf16_offset {
            return Ok(idx);
        }
        let next_acc = acc + ch.len_utf16();
        if next_acc > utf16_offset {
            return Err(FormatError::InvalidMarkdownEdit(format!(
                "utf16 offset {utf16_offset} splits a surrogate pair"
            )));
        }
        acc = next_acc;
    }
    if acc == utf16_offset {
        return Ok(text.len());
    }
    Err(FormatError::InvalidMarkdownEdit(format!(
        "utf16 offset {utf16_offset} out of bounds (len={acc})"
    )))
}

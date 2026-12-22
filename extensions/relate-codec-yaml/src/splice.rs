//! Byte-range splices over one file's text, applied together: every byte
//! no splice covers stays as it was, and two splices that overlap refuse
//! the batch.

use std::ops::Range;

use relate_model::folder_codec::CodecError;

struct Splice {
    start: usize,
    end: usize,
    text: String,
}

pub struct Splices<'t> {
    pub(crate) path: &'t str,
    pub(crate) text: &'t str,
    list: Vec<Splice>,
}

impl<'t> Splices<'t> {
    pub fn new(path: &'t str, text: &'t str) -> Self {
        Self {
            path,
            text,
            list: Vec::new(),
        }
    }

    /// Replaces the bytes `range` with `text`, under [`Splices::apply`]'s
    /// overlap refusal.
    pub fn splice(&mut self, range: Range<usize>, text: String) {
        self.list.push(Splice {
            start: range.start,
            end: range.end,
            text,
        });
    }

    pub(crate) fn fit_splice(&mut self, range: Range<usize>, text: String) {
        let text = crate::text::fit_line_end(self.text, range.clone(), text);
        self.splice(range, text);
    }

    pub fn apply(mut self) -> Result<String, CodecError> {
        self.list.sort_by_key(|s| (s.start, s.end));
        let mut out = String::with_capacity(self.text.len());
        let mut at = 0;
        for splice in &self.list {
            if splice.start < at {
                return Err(unsupported(
                    self.path,
                    "two changes overlap in the same text",
                ));
            }
            out.push_str(&self.text[at..splice.start]);
            out.push_str(&splice.text);
            at = splice.end;
        }
        out.push_str(&self.text[at..]);
        Ok(out)
    }
}

pub(crate) fn unsupported(path: &str, detail: impl std::fmt::Display) -> CodecError {
    CodecError::unsupported(format!("{path}: {detail}"))
}

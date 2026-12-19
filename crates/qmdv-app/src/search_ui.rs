//! Incremental document search UI state and match navigation.

use std::ops::Range;

use qmdv_core::search::{SearchOptions, SearchQuery, TextIndex, text_index};

/// Incremental search UI state for one window.
#[derive(Debug, Default)]
pub(crate) struct SearchUi {
    pub(crate) open: bool,
    pub(crate) query: SearchQuery,
    pub(crate) options: SearchOptions,
    pub(crate) matches: Vec<Range<usize>>,
    pub(crate) current: Option<usize>,
    /// Syntax error from the last regex compile (shown in the search bar).
    pub(crate) error: Option<String>,
    /// The document index is built only while it is needed (bar open or F3)
    /// and dropped when the bar closes or the active document changes, so a
    /// large document is not retained by a closed search bar.
    pub(crate) index: Option<TextIndex>,
    /// Uncommitted IME composition text shown in the bar for this frame.
    pub(crate) preedit: String,
}

impl SearchUi {
    /// Recompute `matches` / `current` / `error` against `index`.
    pub(crate) fn recompute(&mut self) {
        if self.query.is_empty() {
            self.matches.clear();
            self.current = None;
            self.error = None;
            return;
        }
        let Some(index) = self.index.as_ref() else {
            self.matches.clear();
            self.current = None;
            self.error = None;
            return;
        };
        match index.search_with_options(&self.query, self.options) {
            Ok(matches) => {
                self.error = None;
                self.current = (!matches.is_empty()).then_some(0);
                self.matches = matches;
            }
            Err(message) => {
                self.matches.clear();
                self.current = None;
                self.error = Some(message);
            }
        }
    }

    pub(crate) fn has_matches(&self) -> bool {
        !self.matches.is_empty()
    }

    pub(crate) fn current_range(&self) -> Option<Range<usize>> {
        let idx = self.current?;
        self.matches.get(idx).cloned()
    }

    pub(crate) fn step(&mut self, forward: bool) -> Option<Range<usize>> {
        let len = self.matches.len();
        if len == 0 {
            self.current = None;
            return None;
        }
        let next = match self.current {
            Some(idx) if forward => (idx + 1) % len,
            Some(idx) => (idx + len - 1) % len,
            None => 0,
        };
        self.current = Some(next);
        self.matches.get(next).cloned()
    }

    pub(crate) fn toggle_case_sensitive(&mut self) {
        self.options.case_sensitive = !self.options.case_sensitive;
        self.recompute();
    }

    pub(crate) fn toggle_whole_word(&mut self) {
        self.options.whole_word = !self.options.whole_word;
        self.recompute();
    }

    pub(crate) fn toggle_regex(&mut self) {
        self.options.regex = !self.options.regex;
        self.recompute();
    }

    /// Replace the searchable text, keeping the current query and options.
    pub(crate) fn refresh_index(&mut self, index: Option<TextIndex>) {
        match index {
            Some(index) => {
                self.index = Some(index);
                self.recompute();
            }
            None => {
                self.index = None;
                self.query = SearchQuery::default();
                self.matches.clear();
                self.current = None;
                self.error = None;
            }
        }
    }

    /// Rebuild the searchable text for a Markdown `document` (tests).
    #[cfg(test)]
    pub(crate) fn refresh(&mut self, document: Option<&qmdv_core::doc::Document>) {
        self.refresh_index(document.map(text_index));
    }

    /// Rebuild the index lazily if it was released. Returns whether indices
    /// are available afterwards.
    pub(crate) fn ensure_index(&mut self, document: Option<&qmdv_core::doc::Document>) -> bool {
        if self.index.is_some() {
            return true;
        }
        let Some(document) = document else {
            self.matches.clear();
            self.current = None;
            return false;
        };
        self.index = Some(text_index(document));
        self.recompute();
        true
    }

    /// Release the index but keep the query and options (tab switch / reload).
    pub(crate) fn invalidate(&mut self) {
        self.index = None;
        self.matches.clear();
        self.current = None;
    }

    /// Mark the bar open. Returns `false` when it was already open, in which
    /// case the current match cursor must not be reset.
    pub(crate) fn begin(&mut self) -> bool {
        if self.open {
            return false;
        }
        self.open = true;
        true
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.index = None;
        self.preedit.clear();
        self.matches.clear();
        self.current = None;
        self.error = None;
    }

    pub(crate) fn push(&mut self, ch: char) {
        self.query.push(ch);
        self.recompute();
    }

    pub(crate) fn pop(&mut self) {
        self.query.pop();
        self.recompute();
    }

    pub(crate) fn set_preedit(&mut self, text: String) -> bool {
        if self.preedit == text {
            return false;
        }
        self.preedit = text;
        true
    }

    pub(crate) fn query(&self) -> &str {
        self.query.as_str()
    }

    pub(crate) fn status(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        if let Some(error) = &self.error {
            return error.clone();
        }
        if self.matches.is_empty() {
            return "見つかりません".to_owned();
        }
        let current = self.current.map(|i| i + 1).unwrap_or(1);
        format!("{current}/{}", self.matches.len())
    }

    /// The current match, mapped to the projected line of its top-level block
    /// for stronger rendering.
    pub(crate) fn current_highlight(&self) -> Option<qmdv_render::CurrentMatch<'_>> {
        let index = self.index.as_ref()?;
        let range = self.current_range()?;
        let block = index.block_at(range.start)?;
        let span = index.block_spans.get(block)?;
        let block_text = index.text.get(span.clone())?;
        let relative = range.start.checked_sub(span.start)?;
        if relative > block_text.len() {
            return None;
        }
        let line_start = block_text[..relative]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let line_end = block_text[relative..]
            .find('\n')
            .map(|i| relative + i)
            .unwrap_or(block_text.len());
        let line = block_text.get(line_start..line_end)?;
        let start = relative - line_start;
        let end = (start + (range.end - range.start)).min(line.len());
        let line_index = block_text[..line_start]
            .bytes()
            .filter(|b| *b == b'\n')
            .count();
        Some(qmdv_render::CurrentMatch {
            block,
            line_index: Some(line_index),
            line,
            range: start..end,
        })
    }
}

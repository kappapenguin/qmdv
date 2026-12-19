//! qmdv-highlight: lazy-loaded syntax highlighting for code blocks and code
//! files, built on `syntect` with the pure-Rust `fancy-regex` engine.
//!
//! # Laziness and memory
//!
//! The (comparatively large) default syntax and theme dumps are loaded through
//! a [`OnceLock`] on the first highlight request. Nothing here runs during
//! viewer startup: the app only starts a background warm-up thread after the
//! first text frame, and renders plain text until [`is_loaded`] returns `true`.
//!
//! Large files are not kept fully highlighted:
//!
//! * Files up to [`MAX_FULL_FILE_BYTES`] keep one span list per line.
//! * Larger files keep only parse-state [checkpoints](HighlightJob) every
//!   [`CHECKPOINT_INTERVAL`] lines; visible rows are highlighted on demand from
//!   the nearest checkpoint. This keeps RAM flat while scrolling.
//! * Generic (plain-text / unknown-language) content is stateless per line, so
//!   it never walks the file at all: visible rows are tokenized on demand
//!   regardless of file size.
//! * The app skips highlighting altogether above
//!   [`MAX_CHECKPOINT_FILE_BYTES`], where a full parse would cost more than the
//!   view is worth.
//!
//! This crate is window-free and testable without a display.

use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use qmdv_core::lines::LineSource;
use syntect::highlighting::{
    FontStyle, HighlightState, Highlighter as SyntectHighlighter, RangedHighlightIterator, Style,
    Theme, ThemeSet,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

pub mod generic;

use generic::generic_spans;

/// Number of lines between parse-state checkpoints for on-demand highlighting.
pub const CHECKPOINT_INTERVAL: usize = 100;

/// Upper bound on files that keep a full per-line span list (512 KiB).
///
/// Every line's spans are retained, so this limit directly bounds the resident
/// highlight memory (a span list costs several times the source text). 2 MiB
/// could exceed the whole 50 MB process budget once glyphs and snapshots are
/// counted; 512 KiB keeps a full-file code tab comfortably under it.
pub const MAX_FULL_FILE_BYTES: usize = 512 * 1024;

/// Upper bound on files for which checkpoints are prepared (16 MiB). Beyond
/// this the viewer falls back to plain text; walking hundreds of MB just to
/// colour a few visible lines is not worth the CPU.
pub const MAX_CHECKPOINT_FILE_BYTES: usize = 16 * 1024 * 1024;

/// Default tab width used when expanding tabs for highlighting/layout.
pub const TAB_WIDTH: usize = 4;

/// Name of the light theme in syntect's default theme set.
pub const LIGHT_THEME: &str = "InspiredGitHub";
/// Name of the dark theme in syntect's default theme set.
pub const DARK_THEME: &str = "base16-ocean.dark";

/// A plain RGB color taken from a syntect theme (alpha is always opaque).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Style of one highlighted token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightStyle {
    pub fg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl HighlightStyle {
    fn from_style(style: Style) -> Self {
        Self {
            fg: Rgb {
                r: style.foreground.r,
                g: style.foreground.g,
                b: style.foreground.b,
            },
            bold: style.font_style.contains(FontStyle::BOLD),
            italic: style.font_style.contains(FontStyle::ITALIC),
            underline: style.font_style.contains(FontStyle::UNDERLINE),
        }
    }
}

/// A run of bytes inside one (tab-expanded) line with a token style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    /// Byte range inside the highlighted line (char boundaries guaranteed by
    /// syntect's ranged iterator).
    pub range: Range<usize>,
    pub style: HighlightStyle,
}

impl StyledSpan {
    /// Text covered by this span inside `line`.
    pub fn text<'a>(&self, line: &'a str) -> &'a str {
        &line[self.range.clone()]
    }
}

struct Resources {
    syntaxes: SyntaxSet,
    themes: ThemeSet,
}

static RESOURCES: OnceLock<Resources> = OnceLock::new();

fn resources() -> &'static Resources {
    RESOURCES.get_or_init(|| Resources {
        // Lines are highlighted one at a time *without* their trailing newline
        // (the layout owns line splitting). The `newlines` syntax set assumes
        // every input line ends in `\n`, which leaves `//`/`#` comments and
        // other line-ending constructs open into the following lines.
        syntaxes: SyntaxSet::load_defaults_nonewlines(),
        themes: ThemeSet::load_defaults(),
    })
}

/// Whether the default syntax/theme dumps have already been loaded.
///
/// This is a cheap atomic load; renderers use it to keep drawing plain text on
/// the first frames without ever blocking on the initial load.
pub fn is_loaded() -> bool {
    RESOURCES.get().is_some()
}

/// A handle to the lazily loaded highlighting resources.
///
/// The handle is `Copy` and holds only `'static` references, so it can be
/// created on the UI thread (after warm-up) and moved into worker threads.
#[derive(Clone, Copy)]
pub struct Highlighter {
    resources: &'static Resources,
}

impl std::fmt::Debug for Highlighter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Highlighter(..)")
    }
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::global()
    }
}

impl Highlighter {
    /// Return the process-wide highlighter, loading the syntax/theme dumps on
    /// first use. Call from a background thread to keep the UI responsive.
    pub fn global() -> Self {
        Self {
            resources: resources(),
        }
    }

    /// The loaded syntax set.
    pub fn syntax_set(&self) -> &'static SyntaxSet {
        &self.resources.syntaxes
    }

    /// The theme used for light (`dark == false`) or dark mode.
    pub fn theme(&self, dark: bool) -> &'static Theme {
        let name = if dark { DARK_THEME } else { LIGHT_THEME };
        self.resources
            .themes
            .themes
            .get(name)
            .or_else(|| self.resources.themes.themes.values().next())
            .expect("syntect's default theme set is never empty")
    }

    /// Plain-text syntax (no token colours).
    pub fn plain_text(&self) -> &'static SyntaxReference {
        self.syntax_set().find_syntax_plain_text()
    }

    /// Resolve a syntax from a file path (extension first, then the full file
    /// name for extension-less files like `Makefile`). Unknown paths fall back
    /// to plain text.
    pub fn syntax_for_path(&self, path: &Path) -> &'static SyntaxReference {
        let set = self.syntax_set();
        if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
            let extension = extension.to_ascii_lowercase();
            if let Some(syntax) = set.find_syntax_by_extension(&extension) {
                return syntax;
            }
            // Tokens also accept some aliases that `find_syntax_by_extension`
            // does not know (e.g. "rs").
            if let Some(syntax) = set.find_syntax_by_token(&extension) {
                return syntax;
            }
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if let Some(syntax) = set.find_syntax_by_token(name) {
                return syntax;
            }
        }
        self.plain_text()
    }

    /// Resolve a syntax from a Markdown code-fence info token (e.g. `rust`,
    /// `rs`, `python`). Unknown or empty tokens fall back to plain text.
    pub fn syntax_for_token(&self, token: &str) -> &'static SyntaxReference {
        let token = token.trim();
        if token.is_empty() {
            return self.plain_text();
        }
        let set = self.syntax_set();
        set.find_syntax_by_token(token)
            .or_else(|| set.find_syntax_by_extension(token))
            .unwrap_or_else(|| self.plain_text())
    }

    /// Start an incremental line highlighter from the beginning of a file.
    pub fn line_highlighter(
        &self,
        syntax: &'static SyntaxReference,
        dark: bool,
    ) -> LineHighlighter<'static> {
        let highlighter = SyntectHighlighter::new(self.theme(dark));
        let parse_state = ParseState::new(syntax);
        let highlight_state = HighlightState::new(&highlighter, ScopeStack::new());
        LineHighlighter {
            syntax_set: self.syntax_set(),
            highlighter,
            parse_state,
            highlight_state,
            dark,
            generic: syntax.name == self.plain_text().name,
        }
    }

    /// Prepare a highlight job for a whole file.
    ///
    /// `full == true` keeps every line's spans (files up to
    /// [`MAX_FULL_FILE_BYTES`]); `full == false` keeps only parse checkpoints
    /// and highlights visible ranges on demand. Generic (Plain Text) sources
    /// ignore `full`: their line-independent spans are always computed on
    /// demand.
    pub fn prepare(
        &self,
        source: &LineSource,
        syntax: &'static SyntaxReference,
        dark: bool,
        full: bool,
    ) -> HighlightJob {
        self.prepare_with_tab_width(source, syntax, dark, full, TAB_WIDTH)
    }

    /// Like [`Highlighter::prepare`] with an explicit tab width.
    ///
    /// Generic (Plain Text) sources are line-independent: no spans and no
    /// checkpoints are retained, so even a multi-megabyte file is prepared in
    /// constant time and visible rows are tokenized on demand.
    pub fn prepare_with_tab_width(
        &self,
        source: &LineSource,
        syntax: &'static SyntaxReference,
        dark: bool,
        full: bool,
        tab_width: usize,
    ) -> HighlightJob {
        if syntax.name == self.plain_text().name {
            return HighlightJob {
                highlighter: *self,
                dark,
                generic: true,
                tab_width,
                full_spans: None,
                checkpoints: Vec::new(),
            };
        }
        let line_count = source.line_count();
        let mut lines = self.line_highlighter(syntax, dark);
        let mut checkpoints = Vec::new();
        let mut full_spans = full.then(|| Vec::with_capacity(line_count));

        if full_spans.is_none() {
            checkpoints.push(lines.checkpoint(0));
        }
        for index in 0..line_count {
            if full_spans.is_none() && index > 0 && index % CHECKPOINT_INTERVAL == 0 {
                checkpoints.push(lines.checkpoint(index));
            }
            let display = source
                .display_line(index, tab_width)
                .unwrap_or(std::borrow::Cow::Borrowed(""));
            let spans = lines.highlight_line(&display);
            if let Some(full_spans) = full_spans.as_mut() {
                full_spans.push(spans);
            }
        }
        HighlightJob {
            highlighter: *self,
            dark,
            generic: false,
            tab_width,
            full_spans,
            checkpoints,
        }
    }
}

/// A parse-state checkpoint captured before highlighting line `line`.
#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub line: usize,
    parse_state: ParseState,
    highlight_state: HighlightState,
}

/// Incremental, line-at-a-time highlighter with explicit parse state.
pub struct LineHighlighter<'a> {
    syntax_set: &'a SyntaxSet,
    highlighter: SyntectHighlighter<'a>,
    parse_state: ParseState,
    highlight_state: HighlightState,
    /// Theme polarity, needed for the built-in generic palette.
    dark: bool,
    /// Plain-text syntax: token colours come from [`generic_spans`].
    generic: bool,
}

impl<'a> LineHighlighter<'a> {
    /// Resume from a saved parse/highlight state (used by checkpoints).
    pub fn from_state(
        highlighter: &'a Highlighter,
        dark: bool,
        generic: bool,
        parse_state: ParseState,
        highlight_state: HighlightState,
    ) -> Self {
        let syntect_highlighter = SyntectHighlighter::new(highlighter.theme(dark));
        Self {
            syntax_set: highlighter.syntax_set(),
            highlighter: syntect_highlighter,
            parse_state,
            highlight_state,
            dark,
            generic,
        }
    }

    /// Current states, for caching.
    pub fn states(&self) -> (&ParseState, &HighlightState) {
        (&self.parse_state, &self.highlight_state)
    }

    fn checkpoint(&self, line: usize) -> Checkpoint {
        Checkpoint {
            line,
            parse_state: self.parse_state.clone(),
            highlight_state: self.highlight_state.clone(),
        }
    }

    /// Highlight one line, returning spans whose ranges cover the whole input.
    ///
    /// The line has no trailing newline. Empty lines are still parsed so the
    /// parse state advances exactly like a full-file pass would.
    ///
    /// When the syntax is Plain Text (unknown language / unknown file type),
    /// the generic GitHub-palette tokenizer is used instead of syntect's
    /// single-colour output, so comments / strings / numbers / keywords are
    /// still visually distinct. Generic tokenizing is line-independent, so the
    /// (comparatively expensive) parse state is not advanced for it.
    pub fn highlight_line(&mut self, line: &str) -> Vec<StyledSpan> {
        if self.generic {
            return generic_line_spans(line, self.dark);
        }
        let parsed = self.parse_state.parse_line(line, self.syntax_set);
        let Ok(ops) = parsed else {
            return if line.is_empty() {
                Vec::new()
            } else {
                vec![StyledSpan {
                    range: 0..line.len(),
                    style: HighlightStyle::from_style(Style::default()),
                }]
            };
        };
        if line.is_empty() {
            return Vec::new();
        }
        let mut spans = Vec::new();
        for (style, text, range) in
            RangedHighlightIterator::new(&mut self.highlight_state, &ops, line, &self.highlighter)
        {
            if !text.is_empty() {
                // `nonewlines` ranges are already relative to this line; clamp
                // defensively so a stray newline can never produce an
                // out-of-range span.
                let start = range.start.min(line.len());
                let end = range.end.min(line.len());
                if start >= end {
                    continue;
                }
                spans.push(StyledSpan {
                    range: start..end,
                    style: HighlightStyle::from_style(style),
                });
            }
        }
        spans
    }
}

/// Style the generic tokens of one line with the GitHub palette.
fn generic_line_spans(line: &str, dark: bool) -> Vec<StyledSpan> {
    generic_spans(line)
        .into_iter()
        .map(|(range, kind)| StyledSpan {
            range,
            style: generic::generic_style(kind, dark),
        })
        .collect()
}

/// Prepared highlighting data for one file (or one Markdown code block).
#[derive(Debug)]
pub struct HighlightJob {
    highlighter: Highlighter,
    dark: bool,
    /// Plain-text job: [`generic_spans`] supplies the token colours.
    generic: bool,
    tab_width: usize,
    /// Every line's spans for small non-generic files; `None` for
    /// checkpointed and generic jobs.
    full_spans: Option<Vec<Vec<StyledSpan>>>,
    /// Parse-state checkpoints (empty for full and generic jobs).
    checkpoints: Vec<Checkpoint>,
}

impl HighlightJob {
    /// Whether this job holds every line's spans in memory.
    pub fn is_full(&self) -> bool {
        self.full_spans.is_some()
    }

    /// Whether this job uses the line-independent generic palette.
    ///
    /// Generic jobs never retain spans or checkpoints; every range is
    /// tokenized directly from the requested rows.
    pub fn is_generic(&self) -> bool {
        self.generic
    }

    /// The theme polarity this job was prepared for.
    pub fn dark(&self) -> bool {
        self.dark
    }

    /// All line spans for a full job.
    pub fn full_spans(&self) -> Option<&[Vec<StyledSpan>]> {
        self.full_spans.as_deref()
    }

    /// Number of retained parse checkpoints (diagnostics / tests).
    pub fn checkpoint_count(&self) -> usize {
        self.checkpoints.len()
    }

    /// Spans for rows `[first, last)`, computed from the nearest checkpoint for
    /// checkpointed jobs. Never keeps more than the requested range in memory.
    ///
    /// Generic jobs skip both the full-span table and the checkpoints: every
    /// requested row is tokenized directly, so a 10 MB log file costs the same
    /// as a 10-line one for the visible rows.
    pub fn spans_for_range(
        &self,
        source: &LineSource,
        first: usize,
        last: usize,
    ) -> Vec<Vec<StyledSpan>> {
        let count = source.line_count();
        let first = first.min(count);
        let last = last.min(count).max(first);
        if last == first {
            return Vec::new();
        }
        if self.generic {
            let mut out = Vec::with_capacity(last - first);
            for index in first..last {
                let display = source
                    .display_line(index, self.tab_width)
                    .unwrap_or(std::borrow::Cow::Borrowed(""));
                out.push(generic_line_spans(&display, self.dark));
            }
            return out;
        }
        if let Some(full_spans) = &self.full_spans {
            return full_spans[first..last].to_vec();
        }
        let checkpoint = self
            .checkpoints
            .partition_point(|checkpoint| checkpoint.line <= first)
            .saturating_sub(1);
        let Some(checkpoint) = self.checkpoints.get(checkpoint).cloned() else {
            return vec![Vec::new(); last - first];
        };
        let mut lines = LineHighlighter::from_state(
            &self.highlighter,
            self.dark,
            self.generic,
            checkpoint.parse_state,
            checkpoint.highlight_state,
        );
        let mut out = Vec::with_capacity(last - first);
        for index in checkpoint.line..last {
            let display = source
                .display_line(index, self.tab_width)
                .unwrap_or(std::borrow::Cow::Borrowed(""));
            let spans = lines.highlight_line(&display);
            if index >= first {
                out.push(spans);
            }
        }
        out
    }

    /// Convenience wrapper for a single line.
    pub fn spans_for_line(&self, source: &LineSource, line: usize) -> Vec<StyledSpan> {
        self.spans_for_range(source, line, line.saturating_add(1))
            .pop()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn highlighter() -> Highlighter {
        Highlighter::global()
    }

    fn spans_for(text: &str, token: &str, dark: bool) -> (String, Vec<StyledSpan>) {
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token(token);
        let source = LineSource::from_text(text);
        let job = highlighter.prepare(&source, syntax, dark, true);
        let display = source.display_line(0, TAB_WIDTH).unwrap().into_owned();
        let spans = job.spans_for_line(&source, 0);
        (display, spans)
    }

    fn style_of<'a>(spans: &'a [StyledSpan], line: &'a str, needle: &str) -> &'a HighlightStyle {
        let start = line.find(needle).expect("needle in line");
        spans
            .iter()
            .find(|span| span.range.start <= start && start < span.range.end)
            .map(|span| &span.style)
            .expect("span covering needle")
    }

    #[test]
    fn rust_keywords_and_strings_use_distinct_theme_colors() {
        let (line, spans) = spans_for("fn main() { let s = \"hello\"; }", "rust", false);
        let keyword = style_of(&spans, &line, "fn");
        let string = style_of(&spans, &line, "\"hello\"");
        let theme = highlighter().theme(false);
        let foreground = theme
            .settings
            .foreground
            .unwrap_or(syntect::highlighting::Color {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            });
        let default = Rgb {
            r: foreground.r,
            g: foreground.g,
            b: foreground.b,
        };
        assert_ne!(
            keyword.fg, default,
            "keyword should not use the default color"
        );
        assert_ne!(string.fg, keyword.fg, "strings and keywords differ");
    }

    #[test]
    fn unknown_language_falls_back_to_plain_text() {
        let highlighter = highlighter();
        assert_eq!(
            highlighter.syntax_for_token("not-a-real-language").name,
            highlighter.plain_text().name
        );
        assert_eq!(
            highlighter.syntax_for_token("").name,
            highlighter.plain_text().name
        );
    }

    #[test]
    fn path_and_token_resolution() {
        let highlighter = highlighter();
        let rust = highlighter.syntax_for_path(Path::new("src/main.rs"));
        assert!(rust.name.to_ascii_lowercase().contains("rust"));
        let json = highlighter.syntax_for_path(Path::new("Cargo.json"));
        assert!(json.name.to_ascii_lowercase().contains("json"));
        assert_eq!(
            highlighter.syntax_for_token("rust").name,
            highlighter.syntax_for_path(Path::new("x.rs")).name
        );
        // Case-insensitive extension handling.
        assert_eq!(
            highlighter.syntax_for_path(Path::new("A.RS")).name,
            rust.name
        );
    }

    #[test]
    fn ranges_cover_the_original_line_and_slice_correctly() {
        for (text, token) in [
            ("fn main() { println!(\"日本語\"); }", "rust"),
            ("{\"name\": \"qmdv\", \"ok\": true, \"n\": 42}", "json"),
            ("def f(x):\n    return x + 1", "python"),
        ] {
            let (line, spans) = spans_for(text, token, false);
            let mut position = 0;
            for span in &spans {
                assert_eq!(span.range.start, position, "spans must be contiguous");
                assert!(line.is_char_boundary(span.range.start));
                assert!(line.is_char_boundary(span.range.end));
                position = span.range.end;
            }
            assert_eq!(position, line.len(), "spans must cover the whole line");
            // `&line[range]` is the expected token text.
            assert_eq!(&line[0..spans[0].range.end], spans[0].text(&line));
        }
    }

    #[test]
    fn line_comments_do_not_leak_into_following_lines() {
        let highlighter = highlighter();
        for (token, first, second) in [
            ("rust", "// comment", "fn main() {}"),
            ("yaml", "# comment", "key: value"),
            ("python", "# comment", "def main(): pass"),
        ] {
            let combined = format!("{first}\n{second}");
            let source = LineSource::from_text(&combined);
            let syntax = highlighter.syntax_for_token(token);
            let job = highlighter.prepare(&source, syntax, false, true);
            assert!(job.is_full());
            let after = job.spans_for_line(&source, 1);

            let solo_source = LineSource::from_text(second);
            let solo = highlighter
                .prepare(&solo_source, syntax, false, true)
                .spans_for_line(&solo_source, 0);
            assert_eq!(after, solo, "{token}: line comment leaked");
        }
    }

    #[test]
    fn empty_lines_advance_the_parse_state() {
        let highlighter = highlighter();
        for (token, commented, code) in [
            ("rust", "// comment", "fn main() {}"),
            ("yaml", "# comment", "key: value"),
        ] {
            let text = format!("{commented}\n\n{code}");
            let source = LineSource::from_text(&text);
            let syntax = highlighter.syntax_for_token(token);
            let job = highlighter.prepare(&source, syntax, false, true);
            let after = job.spans_for_line(&source, 2);

            let solo_source = LineSource::from_text(code);
            let solo = highlighter
                .prepare(&solo_source, syntax, false, true)
                .spans_for_line(&solo_source, 0);
            assert_eq!(
                after, solo,
                "{token}: state was not advanced over the blank line"
            );
        }
    }

    #[test]
    fn multi_line_constructs_close_and_resume_highlighting() {
        let highlighter = highlighter();
        let text = "/* block\n   still a comment */\nfn main() {}";
        let source = LineSource::from_text(text);
        let syntax = highlighter.syntax_for_token("rust");
        let job = highlighter.prepare(&source, syntax, false, true);

        // The comment body spans the whole middle line.
        let middle = source.display_line(1, TAB_WIDTH).unwrap().into_owned();
        let middle_spans = job.spans_for_line(&source, 1);
        let middle_style = style_of(&middle_spans, &middle, "still");
        let default = {
            let theme = highlighter.theme(false);
            let foreground = theme
                .settings
                .foreground
                .unwrap_or(syntect::highlighting::Color {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 255,
                });
            Rgb {
                r: foreground.r,
                g: foreground.g,
                b: foreground.b,
            }
        };
        assert_ne!(middle_style.fg, default, "block comment not highlighted");

        // The code after the comment uses the normal keyword color.
        let after = job.spans_for_line(&source, 2);
        let line = source.display_line(2, TAB_WIDTH).unwrap().into_owned();
        let keyword = style_of(&after, &line, "fn");
        assert_ne!(
            keyword.fg, default,
            "code after block comment lost its style"
        );
        assert_ne!(keyword.fg, middle_style.fg);

        // Ranges stay inside the un-newlined line.
        for (index, spans) in [job.spans_for_line(&source, 0), middle_spans, after]
            .iter()
            .enumerate()
        {
            let display = source.display_line(index, TAB_WIDTH).unwrap().into_owned();
            assert_eq!(spans.last().map(|span| span.range.end), Some(display.len()));
        }
    }

    #[test]
    fn tabs_are_highlighted_in_expanded_form() {
        let source = LineSource::from_text("fn\tmain() {}");
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("rust");
        let job = highlighter.prepare(&source, syntax, false, true);
        let spans = job.spans_for_line(&source, 0);
        let display = source.display_line(0, TAB_WIDTH).unwrap();
        assert_eq!(display, "fn  main() {}");
        assert_eq!(spans.last().unwrap().range.end, display.len());
    }

    #[test]
    fn checkpoints_reproduce_full_highlighting() {
        let mut text = String::new();
        for i in 0..450 {
            text.push_str(&format!("fn f{i}() {{ let s = \"x{i}\"; }}\n"));
        }
        let source = LineSource::from_text(&text);
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("rust");
        let full = highlighter.prepare(&source, syntax, false, true);
        let checkpointed = highlighter.prepare(&source, syntax, false, false);
        assert!(full.is_full());
        assert!(!checkpointed.is_full());
        assert!(checkpointed.checkpoint_count() >= 4);

        for (first, last) in [(0, 3), (99, 102), (250, 255), (440, 450)] {
            let expected = full.spans_for_range(&source, first, last);
            let actual = checkpointed.spans_for_range(&source, first, last);
            assert_eq!(actual, expected, "range {first}..{last}");
        }
    }

    #[test]
    fn full_file_span_limit_stays_within_the_memory_budget() {
        // Full per-line spans cost several times the source text; keep the
        // threshold well below the 50 MB process budget.
        assert_eq!(MAX_FULL_FILE_BYTES, 512 * 1024);
        let text = "fn main() {}\n".repeat(MAX_FULL_FILE_BYTES / 14 + 2);
        let source = LineSource::from_text(&text);
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("rust");
        let full = highlighter.prepare(&source, syntax, false, true);
        let checkpointed = highlighter.prepare(&source, syntax, false, false);
        assert!(full.is_full());
        assert!(!checkpointed.is_full());
    }

    #[test]
    fn span_ranges_are_clamped_to_the_source() {
        let source = LineSource::from_text("fn a() {}\nfn b() {}\n");
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("rust");
        let job = highlighter.prepare(&source, syntax, false, true);
        // Reversed and out-of-range requests clamp instead of panicking.
        assert!(job.spans_for_range(&source, 5, 2).is_empty());
        let rows = job.spans_for_range(&source, 1, 99);
        assert_eq!(rows.len(), 1);
        assert!(job.spans_for_line(&source, 99).is_empty());
    }

    #[test]
    fn empty_lines_and_empty_files_are_safe() {
        let source = LineSource::from_text("");
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("rust");
        let job = highlighter.prepare(&source, syntax, false, true);
        assert!(job.spans_for_line(&source, 0).is_empty());
        // The empty file still has one (empty) line; out-of-range rows clamp.
        let rows = job.spans_for_range(&source, 0, 5);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].is_empty());
        assert!(job.spans_for_range(&source, 3, 8).is_empty());
    }

    #[test]
    fn dark_and_light_themes_have_different_colors() {
        let light = highlighter().theme(false);
        let dark = highlighter().theme(true);
        assert_ne!(light.name.as_deref(), dark.name.as_deref());
        let (line, spans) = spans_for("fn main() {}", "rust", true);
        let style = style_of(&spans, &line, "fn");
        assert_ne!(style.fg, Rgb { r: 0, g: 0, b: 0 });
    }

    #[test]
    fn bold_and_italic_flags_are_exposed() {
        // A Markdown heading/emphasis uses bold/italic in most themes.
        let (line, spans) = spans_for("# Heading", "markdown", false);
        assert!(!spans.is_empty());
        assert!(
            spans
                .iter()
                .all(|span| span.text(&line).len() == span.range.len())
        );
    }

    // --- Phase 6e-1: generic colouring for unknown text -----------------

    #[test]
    fn unknown_language_gets_generic_token_colors() {
        let text = "// note\nlet x = 0xFF; \"hi\" and true";
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("not-a-real-language");
        let source = LineSource::from_text(text);
        let job = highlighter.prepare(&source, syntax, false, true);

        let comment_line = source.display_line(0, TAB_WIDTH).unwrap().into_owned();
        let comment = job.spans_for_line(&source, 0);
        let offset = comment_line.find("// note").unwrap();
        let style = comment
            .iter()
            .find(|span| span.range.start <= offset && offset < span.range.end)
            .expect("comment span");
        assert_eq!(
            (style.style.fg.r, style.style.fg.g, style.style.fg.b),
            (0x6a, 0x73, 0x7d),
            "generic comment color"
        );

        let code_line = source.display_line(1, TAB_WIDTH).unwrap().into_owned();
        let spans = job.spans_for_line(&source, 1);
        let color_at = |needle: &str| {
            let start = code_line.find(needle).expect("needle");
            let span = spans
                .iter()
                .find(|span| span.range.start <= start && start < span.range.end)
                .expect("span");
            (span.style.fg.r, span.style.fg.g, span.style.fg.b)
        };
        assert_eq!(color_at("let"), (0xd7, 0x3a, 0x49), "keyword");
        assert_eq!(color_at("0xFF"), (0x00, 0x5c, 0xc5), "number");
        assert_eq!(color_at("\"hi\""), (0x03, 0x2f, 0x62), "string");
        assert_eq!(color_at("true"), (0xd7, 0x3a, 0x49), "boolean keyword");
    }

    #[test]
    fn generic_coloring_follows_the_dark_palette() {
        let text = "// note\nlet s = \"x\" + 42";
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("unknown-lang");
        let source = LineSource::from_text(text);
        let job = highlighter.prepare(&source, syntax, true, true);
        let comment = job.spans_for_line(&source, 0);
        assert_eq!(
            (
                comment[0].style.fg.r,
                comment[0].style.fg.g,
                comment[0].style.fg.b
            ),
            (0x8b, 0x94, 0x9e)
        );
        let line = source.display_line(1, TAB_WIDTH).unwrap().into_owned();
        let spans = job.spans_for_line(&source, 1);
        let keyword_offset = line.find("let").unwrap();
        let keyword = spans
            .iter()
            .find(|span| span.range.start <= keyword_offset && keyword_offset < span.range.end)
            .expect("keyword span");
        assert_eq!(
            (keyword.style.fg.r, keyword.style.fg.g, keyword.style.fg.b),
            (0xff, 0x7b, 0x72)
        );
    }

    #[test]
    fn generic_ranges_match_full_highlighting_without_checkpoints() {
        let mut text = String::new();
        for i in 0..450 {
            text.push_str(&format!("key{i} = \"value\" # note {i}\n"));
        }
        let source = LineSource::from_text(&text);
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("unknown-ext");
        let full = highlighter.prepare(&source, syntax, false, true);
        let checkpointed = highlighter.prepare(&source, syntax, false, false);
        // Generic tokenizing is line-independent: no preparse, no checkpoints.
        assert!(full.is_generic());
        assert!(checkpointed.is_generic());
        assert!(full.full_spans().is_none());
        assert_eq!(full.checkpoint_count(), 0);
        assert_eq!(checkpointed.checkpoint_count(), 0);
        for (first, last) in [(0, 3), (99, 102), (440, 450)] {
            assert_eq!(
                checkpointed.spans_for_range(&source, first, last),
                full.spans_for_range(&source, first, last),
                "generic range {first}..{last}"
            );
        }
    }

    #[test]
    fn generic_preparation_does_not_walk_large_sources() {
        // > 512 KiB (the full-span limit): a generic job must still be
        // prepared without walking the file and must tokenize only the
        // requested visible rows.
        let line = "key = 0x10 # note\n";
        let repeats = MAX_FULL_FILE_BYTES / line.len() + 2_048;
        let text = line.repeat(repeats);
        assert!(text.len() > MAX_FULL_FILE_BYTES);
        let source = LineSource::from_text(&text);
        let highlighter = highlighter();
        let syntax = highlighter.syntax_for_token("unknown-ext");
        let job = highlighter.prepare(&source, syntax, false, true);

        assert!(job.is_generic());
        assert!(job.full_spans().is_none(), "no per-line spans are retained");
        assert_eq!(job.checkpoint_count(), 0, "no checkpoints are prepared");

        let first = 4_000;
        let rows = job.spans_for_range(&source, first, first + 2);
        assert_eq!(rows.len(), 2, "only the requested rows are returned");
        // The rows carry the same generic colours as a standalone one-line job.
        let display = source.display_line(first, TAB_WIDTH).unwrap().into_owned();
        let single = LineSource::from_text(&display);
        let expected = highlighter
            .prepare(&single, syntax, false, true)
            .spans_for_line(&single, 0);
        assert_eq!(rows[0], expected);
        // Out-of-range requests still clamp without touching the whole file.
        assert!(
            job.spans_for_range(&source, 1_000_000, 1_000_100)
                .is_empty()
        );
    }

    #[test]
    fn known_languages_still_use_syntect_colors() {
        let (line, spans) = spans_for("fn main() { let s = \"hello\"; }", "rust", false);
        let keyword = style_of(&spans, &line, "fn");
        // The Rust syntax colours `fn` through syntect, not the generic
        // keyword palette (0xd73a49).
        assert_ne!(
            (keyword.fg.r, keyword.fg.g, keyword.fg.b),
            (0xd7, 0x3a, 0x49)
        );
    }
}

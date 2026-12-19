//! Generic token colouring for plain-text and unknown-language content.
//!
//! `syntect` only knows the languages it ships with; a `.log`, a `.env`, a
//! config file with an unusual extension or a Markdown fence tagged with an
//! unknown language would otherwise render as a single flat colour. This
//! module applies a small, deliberately conservative heuristic that colours
//! comments, strings, numbers and common keywords with GitHub's palette so
//! unknown text still reads well.
//!
//! The tokenizer works on one (tab-expanded) line at a time, has no state
//! between lines and never panics on arbitrary UTF-8 input. It is purely a
//! presentation aid: false positives (e.g. `don't` starting a string) are
//! harmless and prefered over missing obvious tokens.

use std::ops::Range;

use crate::{HighlightStyle, Rgb};

/// Token classes recognised by [`generic_spans`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericKind {
    Comment,
    String,
    Number,
    Keyword,
}

/// GitHub light palette (comment / string / number / keyword).
const LIGHT: [(u8, u8, u8); 4] = [
    (0x6a, 0x73, 0x7d), // #6a737d
    (0x03, 0x2f, 0x62), // #032f62
    (0x00, 0x5c, 0xc5), // #005cc5
    (0xd7, 0x3a, 0x49), // #d73a49
];

/// GitHub dark palette (comment / string / number / keyword).
const DARK: [(u8, u8, u8); 4] = [
    (0x8b, 0x94, 0x9e), // #8b949e
    (0xa5, 0xd6, 0xff), // #a5d6ff
    (0x79, 0xc0, 0xff), // #79c0ff
    (0xff, 0x7b, 0x72), // #ff7b72
];

impl GenericKind {
    fn index(self) -> usize {
        match self {
            GenericKind::Comment => 0,
            GenericKind::String => 1,
            GenericKind::Number => 2,
            GenericKind::Keyword => 3,
        }
    }
}

/// The span style used for `kind` in light or dark mode.
pub fn generic_style(kind: GenericKind, dark: bool) -> HighlightStyle {
    let (r, g, b) = if dark {
        DARK[kind.index()]
    } else {
        LIGHT[kind.index()]
    };
    HighlightStyle {
        fg: Rgb { r, g, b },
        bold: false,
        italic: false,
        underline: false,
    }
}

/// Keywords recognised by the generic tokenizer (word-boundary matched).
const KEYWORDS: &[&str] = &[
    "true", "false", "null", "nil", "None", "Some", "let", "fn", "if", "else", "for", "while",
    "return", "import", "export", "def", "class", "var", "const", "function", "end", "then", "do",
    "local", "echo", "set", "use", "pub", "match", "case", "switch", "break", "continue", "new",
    "this", "self",
];

fn is_keyword(word: &str) -> bool {
    KEYWORDS.contains(&word)
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether the byte at `index` starts a line comment.
///
/// * `//` may appear anywhere.
/// * `--` only starts a comment at the line start or after whitespace, and
///   only when followed by whitespace or the end of the line. This keeps
///   command-line flags (`--flag`), operators (`i--`) and `a--b` uncoloured
///   while still matching SQL (`-- note`) and Lua-style comments.
/// * `#` only starts a comment at the line start or after whitespace (so
///   `$#`, `C#` and `a#b` are not comments).
/// * `;` only starts a comment as the first non-whitespace character (INI).
fn starts_comment(bytes: &[u8], index: usize) -> bool {
    match (bytes[index], bytes.get(index + 1)) {
        (b'/', Some(b'/')) => true,
        (b'-', Some(b'-')) => {
            let before = index == 0 || bytes[index - 1].is_ascii_whitespace();
            let after = !bytes
                .get(index + 2)
                .is_some_and(|byte| !byte.is_ascii_whitespace());
            before && after
        }
        (b'#', _) => index == 0 || bytes[index - 1].is_ascii_whitespace(),
        (b';', _) => bytes[..index].iter().all(u8::is_ascii_whitespace),
        _ => false,
    }
}

/// End (exclusive) of the string literal starting at `start`.
///
/// Handles `\` escapes and unterminated literals (which run to the line end).
fn string_end(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            byte if byte == quote => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

/// End (exclusive) of the number starting at `start` (decimal, hex, float).
fn number_end(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    // Hexadecimal: 0x1F, 0xDEAD_beef.
    if bytes.get(index) == Some(&b'0')
        && matches!(bytes.get(index + 1), Some(b'x' | b'X'))
        && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        index += 2;
        while index < bytes.len() && (bytes[index].is_ascii_hexdigit() || bytes[index] == b'_') {
            index += 1;
        }
        return index;
    }
    while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'_') {
        index += 1;
    }
    // Fractional part only when a digit follows the dot (`1.` stays `1`).
    if bytes.get(index) == Some(&b'.')
        && bytes
            .get(index + 1)
            .is_some_and(|byte| byte.is_ascii_digit())
    {
        index += 1;
        while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'_') {
            index += 1;
        }
    }
    // Optional exponent: 1e9, 2.5E-3.
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        let mut cursor = index + 1;
        if matches!(bytes.get(cursor), Some(b'+' | b'-')) {
            cursor += 1;
        }
        if bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            index = cursor;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
        }
    }
    index
}

/// Colour the generic tokens of one line (ranges never overlap).
///
/// Priority is comment > string > number > keyword; a comment consumes the
/// rest of the line. Returned ranges are byte ranges into `line` and always
/// sit on character boundaries.
pub fn generic_spans(line: &str) -> Vec<(Range<usize>, GenericKind)> {
    let bytes = line.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if starts_comment(bytes, index) {
            spans.push((index..bytes.len(), GenericKind::Comment));
            break;
        }
        let byte = bytes[index];
        if byte == b'"' || byte == b'\'' || byte == b'`' {
            let end = string_end(bytes, index);
            spans.push((index..end, GenericKind::String));
            index = end;
            continue;
        }
        let word_boundary = index == 0 || !is_ident_continue(bytes[index - 1]);
        if byte.is_ascii_digit() && word_boundary {
            let end = number_end(bytes, index);
            if end > index {
                spans.push((index..end, GenericKind::Number));
                index = end;
                continue;
            }
        }
        if is_ident_start(byte) && word_boundary {
            let mut end = index + 1;
            while end < bytes.len() && is_ident_continue(bytes[end]) {
                end += 1;
            }
            if is_keyword(&line[index..end]) {
                spans.push((index..end, GenericKind::Keyword));
            }
            index = end;
            continue;
        }
        index += 1;
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str) -> Vec<(&str, GenericKind)> {
        generic_spans(line)
            .into_iter()
            .map(|(range, kind)| (&line[range], kind))
            .collect()
    }

    #[test]
    fn line_comments_consume_the_rest_of_the_line() {
        assert_eq!(
            kinds("let x = 1; // trailing comment"),
            vec![
                ("let", GenericKind::Keyword),
                ("1", GenericKind::Number),
                ("// trailing comment", GenericKind::Comment),
            ]
        );
        assert_eq!(
            kinds("  # yaml style"),
            vec![(&"  # yaml style"[2..], GenericKind::Comment)]
        );
        assert_eq!(
            kinds("-- sql comment"),
            vec![("-- sql comment", GenericKind::Comment)]
        );
        assert_eq!(
            kinds("; ini comment"),
            vec![("; ini comment", GenericKind::Comment)]
        );
    }

    #[test]
    fn hash_inside_an_identifier_is_not_a_comment() {
        assert!(
            kinds("C# is a language")
                .iter()
                .all(|(_, k)| *k != GenericKind::Comment)
        );
        assert!(kinds("a#b").iter().all(|(_, k)| *k != GenericKind::Comment));
        assert!(
            kinds("$#shell")
                .iter()
                .all(|(_, k)| *k != GenericKind::Comment)
        );
        // Semicolons are only comments as the first non-space character.
        assert!(
            kinds("x = 1; y = 2")
                .iter()
                .all(|(_, k)| *k != GenericKind::Comment)
        );
    }

    #[test]
    fn double_dash_only_comments_when_standalone() {
        // Real comments: at the line start or after whitespace, followed by a
        // space or the line end.
        for line in ["-- sql comment", "  -- indented", "x = 1 -- trailing"] {
            assert!(
                kinds(line)
                    .iter()
                    .any(|(_, kind)| *kind == GenericKind::Comment),
                "{line:?} should contain a comment"
            );
        }
        // Command-line flags, decrement operators and dashed identifiers are
        // not comments.
        for line in ["--flag", "  --flag value", "i--", "a--b", "x -= 1; i--;"] {
            assert!(
                kinds(line)
                    .iter()
                    .all(|(_, kind)| *kind != GenericKind::Comment),
                "{line:?} must not be coloured as a comment"
            );
        }
        // `---` starts with `--` followed by `-`: not a comment either.
        assert!(
            kinds("--- horizontal rule")
                .iter()
                .all(|(_, kind)| *kind != GenericKind::Comment)
        );
    }

    #[test]
    fn strings_are_coloured_with_escapes_and_unterminated_input() {
        assert_eq!(
            kinds(r#"say "hi \" there" now"#),
            vec![(r#""hi \" there""#, GenericKind::String)]
        );
        assert_eq!(
            kinds("'single' \"double\" `tick`"),
            vec![
                ("'single'", GenericKind::String),
                ("\"double\"", GenericKind::String),
                ("`tick`", GenericKind::String),
            ]
        );
        // Unterminated literals run to the end of the line.
        assert_eq!(
            kinds("let s = \"never closed"),
            vec![
                ("let", GenericKind::Keyword),
                ("\"never closed", GenericKind::String),
            ]
        );
    }

    #[test]
    fn numbers_include_decimal_hex_and_float() {
        assert_eq!(
            kinds("42 0xFF 3.14 1e9 2.5E-3"),
            vec![
                ("42", GenericKind::Number),
                ("0xFF", GenericKind::Number),
                ("3.14", GenericKind::Number),
                ("1e9", GenericKind::Number),
                ("2.5E-3", GenericKind::Number),
            ]
        );
        // Digits inside an identifier are not numbers.
        assert!(kinds("abc123").is_empty());
    }

    #[test]
    fn keywords_match_on_word_boundaries_only() {
        assert_eq!(
            kinds("if x then return self"),
            vec![
                ("if", GenericKind::Keyword),
                ("then", GenericKind::Keyword),
                ("return", GenericKind::Keyword),
                ("self", GenericKind::Keyword),
            ]
        );
        // Substrings / identifiers containing keywords are not coloured.
        assert!(kinds("iffy returnValue selff").is_empty());
        assert_eq!(
            kinds("true false null None Some"),
            vec![
                ("true", GenericKind::Keyword),
                ("false", GenericKind::Keyword),
                ("null", GenericKind::Keyword),
                ("None", GenericKind::Keyword),
                ("Some", GenericKind::Keyword),
            ]
        );
    }

    #[test]
    fn spans_never_overlap_and_stay_on_char_boundaries() {
        for line in [
            "fn main() { let s = \"日本語\"; } // コメント",
            "key = 0xDEAD + 1.5 # 値",
            "文字化けしないこと",
            "unterminated '日本語",
        ] {
            let spans = generic_spans(line);
            let mut last = 0;
            for (range, _) in &spans {
                assert!(last <= range.start, "overlapping spans in {line:?}");
                assert!(line.is_char_boundary(range.start));
                assert!(line.is_char_boundary(range.end));
                last = range.end;
            }
            assert!(last <= line.len());
        }
    }

    #[test]
    fn styles_use_the_github_palette() {
        let comment = generic_style(GenericKind::Comment, false);
        assert_eq!(
            (comment.fg.r, comment.fg.g, comment.fg.b),
            (0x6a, 0x73, 0x7d)
        );
        let string = generic_style(GenericKind::String, false);
        assert_eq!((string.fg.r, string.fg.g, string.fg.b), (0x03, 0x2f, 0x62));
        let number = generic_style(GenericKind::Number, false);
        assert_eq!((number.fg.r, number.fg.g, number.fg.b), (0x00, 0x5c, 0xc5));
        let keyword = generic_style(GenericKind::Keyword, false);
        assert_eq!(
            (keyword.fg.r, keyword.fg.g, keyword.fg.b),
            (0xd7, 0x3a, 0x49)
        );

        let comment = generic_style(GenericKind::Comment, true);
        assert_eq!(
            (comment.fg.r, comment.fg.g, comment.fg.b),
            (0x8b, 0x94, 0x9e)
        );
        let string = generic_style(GenericKind::String, true);
        assert_eq!((string.fg.r, string.fg.g, string.fg.b), (0xa5, 0xd6, 0xff));
        let number = generic_style(GenericKind::Number, true);
        assert_eq!((number.fg.r, number.fg.g, number.fg.b), (0x79, 0xc0, 0xff));
        let keyword = generic_style(GenericKind::Keyword, true);
        assert_eq!(
            (keyword.fg.r, keyword.fg.g, keyword.fg.b),
            (0xff, 0x7b, 0x72)
        );
    }

    #[test]
    fn empty_and_whitespace_lines_produce_no_spans() {
        assert!(generic_spans("").is_empty());
        assert!(generic_spans("   ").is_empty());
        assert!(generic_spans("\t").is_empty());
    }
}

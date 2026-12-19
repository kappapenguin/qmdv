//! Safe write-back helpers for toggling GFM task-list checkboxes.

use std::ops::Range;

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Locate the middle byte of a task list marker within an event `range`.
///
/// `pulldown-cmark` reports the range from just after the list bullet through
/// the closing `]` (including up to three leading whitespace bytes). The
/// bytes themselves are re-validated so a transformed/re-parsed fragment can
/// never produce a false offset.
pub(super) fn task_marker_middle_byte(
    source: &[u8],
    range: Range<usize>,
    checked: bool,
) -> Option<usize> {
    let slice = source.get(range.clone())?;
    if slice.len() < 3 || slice.last() != Some(&b']') {
        return None;
    }
    let marker_start = slice.len() - 3;
    if slice[marker_start] != b'[' {
        return None;
    }
    // Only up to three whitespace bytes may precede the marker (the scanner
    // skips at most three spaces before `[`), and no newline is allowed.
    if marker_start > 3
        || !slice[..marker_start]
            .iter()
            .all(|byte| byte.is_ascii_whitespace() && *byte != b'\n' && *byte != b'\r')
    {
        return None;
    }
    let middle = slice[marker_start + 1];
    let valid = match checked {
        true => matches!(middle, b'x' | b'X'),
        false => middle == b' ',
    };
    valid.then_some(range.start + marker_start + 1)
}

/// Toggle a GFM task-list checkbox in `source` at `byte_offset`.
///
/// `byte_offset` is the byte offset of the middle character (`' '` / `'x'` /
/// `'X'`) of `[ ]` / `[x]` / `[X]` in the decoded text (the offset stored in
/// [`super::ListItem::task_offset`]). The source string's own byte positions are
/// tried first; if `source` starts with a literal UTF-8 BOM and that misses, a
/// decoded-without-BOM offset is accepted too. `None` is returned when the
/// offset does not point at a task marker.
pub fn toggle_task_checkbox(source: &str, byte_offset: usize, checked: bool) -> Option<String> {
    let raw = source.as_bytes();
    let updated = toggle_marker_at(raw, byte_offset, checked).or_else(|| {
        if raw.starts_with(&UTF8_BOM) {
            byte_offset
                .checked_add(UTF8_BOM.len())
                .and_then(|center| toggle_marker_at(raw, center, checked))
        } else {
            None
        }
    })?;
    String::from_utf8(updated).ok()
}

/// Raw-byte variant of [`toggle_task_checkbox`].
///
/// A leading UTF-8 BOM (`EF BB BF`) is preserved and automatically accounted
/// for (the offset is relative to the decoded text without the BOM). Every
/// other byte — including CRLF / LF line endings and multi-byte characters —
/// is preserved verbatim.
pub fn toggle_task_checkbox_bytes(
    raw: &[u8],
    byte_offset: usize,
    checked: bool,
) -> Option<Vec<u8>> {
    let bom_len = if raw.starts_with(&UTF8_BOM) {
        UTF8_BOM.len()
    } else {
        0
    };
    let center = byte_offset.checked_add(bom_len)?;
    toggle_marker_at(raw, center, checked)
}

fn toggle_marker_at(raw: &[u8], center: usize, checked: bool) -> Option<Vec<u8>> {
    let left = center.checked_sub(1)?;
    let right = center.checked_add(1)?;
    if raw.get(left) != Some(&b'[') || raw.get(right) != Some(&b']') {
        return None;
    }
    let middle = *raw.get(center)?;
    if !matches!(middle, b' ' | b'x' | b'X') {
        return None;
    }
    let mut out = raw.to_vec();
    out[center] = if checked { b'x' } else { b' ' };
    Some(out)
}

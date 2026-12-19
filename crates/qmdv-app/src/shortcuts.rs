//! Keyboard shortcut normalization, lookup tables, and key guards.

use std::collections::HashMap;

use qmdv_core::settings::{KeySpec, Settings};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

/// Keyboard scrolling while the recent-access list is the visible surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RecentScrollAction {
    /// Relative scroll step in physical pixels.
    By(f32),
    Home,
    End,
}

/// Map a key to a recent-list scroll action (the document body is not visible).
pub(crate) fn recent_key_action(
    key: PhysicalKey,
    line: f32,
    page: f32,
) -> Option<RecentScrollAction> {
    match key {
        PhysicalKey::Code(KeyCode::ArrowUp) => Some(RecentScrollAction::By(-line)),
        PhysicalKey::Code(KeyCode::ArrowDown) => Some(RecentScrollAction::By(line)),
        PhysicalKey::Code(KeyCode::PageUp) => Some(RecentScrollAction::By(-page)),
        PhysicalKey::Code(KeyCode::PageDown) => Some(RecentScrollAction::By(page)),
        PhysicalKey::Code(KeyCode::Home) => Some(RecentScrollAction::Home),
        PhysicalKey::Code(KeyCode::End) => Some(RecentScrollAction::End),
        _ => None,
    }
}

/// Commands that must not touch the document hidden below the recent view.
pub(crate) fn shortcut_blocked_by_recent(command: &str) -> bool {
    matches!(
        command,
        "search"
            | "find_next"
            | "find_prev"
            | "copy"
            | "select_all"
            | "next_tab"
            | "prev_tab"
            | "toggle_sidebar"
            | "toggle_outline"
            | "toggle_wrap"
    )
}

/// Whether a configurable shortcut may fire for this key press.
///
/// Auto-repeat is ignored (holding a key must not reopen the file dialog or
/// close several tabs); plain modifier-less bindings are suspended while the
/// search bar is open (typing is text, not a command) or an IME composition is
/// in progress. Shortcuts with Ctrl/Alt/Cmd stay available everywhere.
pub(crate) fn shortcut_allowed(
    repeat: bool,
    has_command_modifier: bool,
    search_open: bool,
    composing: bool,
) -> bool {
    if repeat || composing {
        return false;
    }
    has_command_modifier || !search_open
}

/// What the search bar does with a key press while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SearchKeyAction {
    /// Close the bar (Esc).
    Close,
    /// Move to the next / previous match (Enter / F3).
    Step { forward: bool },
    /// Delete the last query character.
    Backspace,
    /// Append the event text to the query.
    InsertText,
    /// Not a search key: let the shortcut table and scrolling handle it.
    Pass,
}

/// Route a key press to the open search bar.
///
/// Digit and shifted-symbol keys are plain text: they must edit the query and
/// never reach the `Ctrl+1..9` tab selection or a single-key shortcut.
pub(crate) fn search_key_action(
    code: Option<KeyCode>,
    shift: bool,
    command_modifier: bool,
    composing: bool,
    has_text: bool,
) -> SearchKeyAction {
    match code {
        Some(KeyCode::Escape) => SearchKeyAction::Close,
        Some(KeyCode::Enter) | Some(KeyCode::F3) => SearchKeyAction::Step { forward: !shift },
        Some(KeyCode::Backspace) if !command_modifier && !composing => SearchKeyAction::Backspace,
        _ if !command_modifier && !composing && has_text => SearchKeyAction::InsertText,
        _ => SearchKeyAction::Pass,
    }
}

/// 0-based tab index for a `Ctrl+1..9` press.
///
/// Requires Ctrl (Cmd is accepted as the macOS command modifier) and rejects
/// Alt/Shift, so typing digits — with or without Shift — never switches tabs.
pub(crate) fn tab_select_index(physical: PhysicalKey, modifiers: ModifiersState) -> Option<usize> {
    let PhysicalKey::Code(code) = physical else {
        return None;
    };
    let index = match code {
        KeyCode::Digit1 => 0,
        KeyCode::Digit2 => 1,
        KeyCode::Digit3 => 2,
        KeyCode::Digit4 => 3,
        KeyCode::Digit5 => 4,
        KeyCode::Digit6 => 5,
        KeyCode::Digit7 => 6,
        KeyCode::Digit8 => 7,
        KeyCode::Digit9 => 8,
        _ => return None,
    };
    let command = modifiers.control_key() || modifiers.super_key();
    if !command || modifiers.alt_key() || modifiers.shift_key() {
        return None;
    }
    Some(index)
}

/// Canonical key spec -> command id. Duplicate bindings keep the first
/// command (the panel unbinds the loser when a key is reassigned).
pub(crate) fn build_shortcut_index(settings: &Settings) -> HashMap<String, String> {
    let mut index = HashMap::new();
    for info in qmdv_core::settings::COMMANDS.iter() {
        let Some(value) = settings.shortcuts.get(info.id) else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        if let Ok(spec) = KeySpec::parse(value) {
            index
                .entry(spec.canonical())
                .or_insert_with(|| info.id.to_owned());
        }
    }
    index
}

/// Canonical lookup keys for a key spec, including the Ctrl↔Cmd (Super) alias.
///
/// The first entry is the spec itself; when exactly one of Ctrl/Super is set,
/// the swapped spelling is appended so macOS `Cmd` events find the `Ctrl`
/// defaults and vice versa.
pub(crate) fn shortcut_canonical_candidates(spec: &KeySpec) -> Vec<String> {
    let mut keys = vec![spec.canonical()];
    if spec.ctrl != spec.super_key {
        let alias = KeySpec {
            ctrl: spec.super_key,
            shift: spec.shift,
            alt: spec.alt,
            super_key: spec.ctrl,
            key: spec.key.clone(),
        };
        keys.push(alias.canonical());
    }
    keys
}

/// Human-readable warning for duplicated shortcut bindings.
///
/// Returns `None` when there is no conflict, so the panel can show nothing.
pub(crate) fn shortcut_conflict_notice(conflicts: &[(String, Vec<String>)]) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }
    let parts: Vec<String> = conflicts
        .iter()
        .map(|(key, ids)| {
            let names: Vec<&str> = ids
                .iter()
                .map(|id| {
                    let label = qmdv_core::settings::command_label(id);
                    if label.is_empty() { id.as_str() } else { label }
                })
                .collect();
            format!("{key}（{}）", names.join("・"))
        })
        .collect();
    Some(format!(
        "ショートカットが重複しています: {}",
        parts.join(" / ")
    ))
}

/// Convert a `winit` key event into a normalized [`KeySpec`].
pub(crate) fn event_key_spec(
    event: &winit::event::KeyEvent,
    modifiers: ModifiersState,
) -> Option<KeySpec> {
    let key = event_key_name(event, modifiers.shift_key())?;
    KeySpec::new(
        modifiers.control_key(),
        modifiers.shift_key(),
        modifiers.alt_key(),
        modifiers.super_key(),
        &key,
    )
}

/// Normalized key name for a `winit` event.
///
/// Logical characters win (layout aware); named keys cover function keys and
/// navigation; the physical code is only a fallback for dead/composition keys.
/// While Shift is held, shifted symbols are mapped back to their base key so a
/// binding such as `Ctrl+Shift+,` round-trips through capture and matching.
pub(crate) fn event_key_name(event: &winit::event::KeyEvent, shift: bool) -> Option<String> {
    if let Key::Character(text) = &event.logical_key {
        let mut chars = text.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if shift {
                if let Some(base) = unshift_symbol(ch) {
                    return Some(base.to_owned());
                }
            }
            return Some(ch.to_lowercase().collect());
        }
    }
    if let Key::Named(named) = event.logical_key {
        if let Some(name) = named_key_name(named) {
            return Some(name.to_owned());
        }
    }
    physical_key_name(event.physical_key)
}

/// Physical base key of a symbol produced with Shift on a US layout.
///
/// `+` and `_` are intentionally absent: they are treated as the unshifted
/// `=` / `-` spellings through [`qmdv_core::settings::KeySpec::canonical`], so
/// capturing `Ctrl++` keeps displaying `Ctrl++`.
pub(crate) fn unshift_symbol(ch: char) -> Option<&'static str> {
    Some(match ch {
        '!' => "1",
        '@' => "2",
        '#' => "3",
        '$' => "4",
        '%' => "5",
        '^' => "6",
        '&' => "7",
        '*' => "8",
        '(' => "9",
        ')' => "0",
        '<' => ",",
        '>' => ".",
        '?' => "/",
        ':' => ";",
        '"' => "'",
        '{' => "[",
        '}' => "]",
        '|' => "\\",
        '~' => "`",
        _ => return None,
    })
}

pub(crate) fn named_key_name(key: NamedKey) -> Option<&'static str> {
    Some(match key {
        NamedKey::Escape => "escape",
        NamedKey::Enter => "enter",
        NamedKey::Tab => "tab",
        NamedKey::Space => "space",
        NamedKey::Backspace => "backspace",
        NamedKey::Delete => "delete",
        NamedKey::Insert => "insert",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::PageUp => "pageup",
        NamedKey::PageDown => "pagedown",
        NamedKey::ArrowUp => "up",
        NamedKey::ArrowDown => "down",
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::Pause => "pause",
        NamedKey::PrintScreen => "printscreen",
        NamedKey::F1 => "f1",
        NamedKey::F2 => "f2",
        NamedKey::F3 => "f3",
        NamedKey::F4 => "f4",
        NamedKey::F5 => "f5",
        NamedKey::F6 => "f6",
        NamedKey::F7 => "f7",
        NamedKey::F8 => "f8",
        NamedKey::F9 => "f9",
        NamedKey::F10 => "f10",
        NamedKey::F11 => "f11",
        NamedKey::F12 => "f12",
        NamedKey::F13 => "f13",
        NamedKey::F14 => "f14",
        NamedKey::F15 => "f15",
        NamedKey::F16 => "f16",
        NamedKey::F17 => "f17",
        NamedKey::F18 => "f18",
        NamedKey::F19 => "f19",
        NamedKey::F20 => "f20",
        NamedKey::F21 => "f21",
        NamedKey::F22 => "f22",
        NamedKey::F23 => "f23",
        NamedKey::F24 => "f24",
        _ => return None,
    })
}

/// Physical fallback for keys whose logical value is dead/unidentified.
pub(crate) fn physical_key_name(key: PhysicalKey) -> Option<String> {
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    let name = match code {
        KeyCode::KeyA => "a",
        KeyCode::KeyB => "b",
        KeyCode::KeyC => "c",
        KeyCode::KeyD => "d",
        KeyCode::KeyE => "e",
        KeyCode::KeyF => "f",
        KeyCode::KeyG => "g",
        KeyCode::KeyH => "h",
        KeyCode::KeyI => "i",
        KeyCode::KeyJ => "j",
        KeyCode::KeyK => "k",
        KeyCode::KeyL => "l",
        KeyCode::KeyM => "m",
        KeyCode::KeyN => "n",
        KeyCode::KeyO => "o",
        KeyCode::KeyP => "p",
        KeyCode::KeyQ => "q",
        KeyCode::KeyR => "r",
        KeyCode::KeyS => "s",
        KeyCode::KeyT => "t",
        KeyCode::KeyU => "u",
        KeyCode::KeyV => "v",
        KeyCode::KeyW => "w",
        KeyCode::KeyX => "x",
        KeyCode::KeyY => "y",
        KeyCode::KeyZ => "z",
        KeyCode::Digit0 => "0",
        KeyCode::Digit1 => "1",
        KeyCode::Digit2 => "2",
        KeyCode::Digit3 => "3",
        KeyCode::Digit4 => "4",
        KeyCode::Digit5 => "5",
        KeyCode::Digit6 => "6",
        KeyCode::Digit7 => "7",
        KeyCode::Digit8 => "8",
        KeyCode::Digit9 => "9",
        KeyCode::Comma => ",",
        KeyCode::Period => ".",
        KeyCode::Semicolon => ";",
        KeyCode::Quote => "'",
        KeyCode::Slash => "/",
        KeyCode::Backslash => "\\",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        KeyCode::Minus => "-",
        KeyCode::Equal => "=",
        KeyCode::Backquote => "`",
        // Numpad fallback: `Ctrl++` / `Ctrl+=` and digits work from the keypad
        // when the logical key is dead or unidentified.
        KeyCode::NumpadAdd => "+",
        KeyCode::NumpadSubtract => "-",
        KeyCode::NumpadMultiply => "*",
        KeyCode::NumpadDivide => "/",
        KeyCode::NumpadDecimal => ".",
        KeyCode::Numpad0 => "0",
        KeyCode::Numpad1 => "1",
        KeyCode::Numpad2 => "2",
        KeyCode::Numpad3 => "3",
        KeyCode::Numpad4 => "4",
        KeyCode::Numpad5 => "5",
        KeyCode::Numpad6 => "6",
        KeyCode::Numpad7 => "7",
        KeyCode::Numpad8 => "8",
        KeyCode::Numpad9 => "9",
        _ => return None,
    };
    Some(name.to_owned())
}

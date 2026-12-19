//! User settings: JSON persistence, shortcut bindings and custom-theme colors.
//!
//! The module is intentionally UI-free: it only owns the serialized model, the
//! clamping / validation rules and a small key-spec parser. The desktop app
//! converts `winit` key events into the normalized key names used here (see
//! [`KeySpec`]) and applies the custom colors to `qmdv_render::Theme`, which is
//! a higher layer than `qmdv-core`.
//!
//! Defaults follow `docs/spec.md` §6.2. A malformed file falls back to the defaults
//! with a human-readable warning; an external edit that cannot be parsed is
//! handled by the caller through [`Settings::try_load`] so the running process
//! can keep its current values.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Minimum / maximum wheel scroll amount in text lines.
pub const SCROLL_LINES_MIN: f32 = 0.5;
pub const SCROLL_LINES_MAX: f32 = 15.0;
pub const SCROLL_LINES_DEFAULT: f32 = 3.0;

/// Middle-click autoscroll speed multiplier (base gain is defined by the app).
pub const AUTOSCROLL_SPEED_MIN: f32 = 0.5;
pub const AUTOSCROLL_SPEED_MAX: f32 = 4.0;
pub const AUTOSCROLL_SPEED_DEFAULT: f32 = 2.0;

/// Minimum / maximum base font size in logical pixels.
pub const FONT_SIZE_MIN: f32 = 10.0;
pub const FONT_SIZE_MAX: f32 = 32.0;
pub const FONT_SIZE_DEFAULT: f32 = 16.0;

/// Minimum / maximum body font weight.
pub const FONT_WEIGHT_MIN: u16 = 100;
pub const FONT_WEIGHT_MAX: u16 = 900;
pub const FONT_WEIGHT_DEFAULT: u16 = 400;

/// Minimum / maximum / default tab width in columns (presets: 2 / 4 / 8).
pub const TAB_WIDTH_MIN: usize = 1;
pub const TAB_WIDTH_MAX: usize = 16;
pub const TAB_WIDTH_DEFAULT: usize = crate::lines::TAB_WIDTH;

/// Clamp a tab width setting to `1..=16`, falling back to `4` for `0`.
pub fn sanitize_tab_width(width: usize) -> usize {
    if width == 0 {
        TAB_WIDTH_DEFAULT
    } else {
        width.clamp(TAB_WIDTH_MIN, TAB_WIDTH_MAX)
    }
}
/// Weight added for `<strong>` text (kept distinct from headings).
pub const BOLD_WEIGHT_DELTA: u16 = 300;
/// Weight added for headings, so the hierarchy stays visible when the user
/// picks a heavy body weight.
pub const HEADING_WEIGHT_DELTA: u16 = 200;

/// Theme selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
    Custom,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::Custom => "custom",
        }
    }
}

/// How the Markdown document body is sized horizontally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageWidthMode {
    /// Fill the viewport width (the original behavior).
    #[default]
    Auto,
    /// Cap the page at a readable width and center it horizontally.
    Readable,
    /// Keep at least a fixed page width and scroll the document horizontally
    /// when the viewport is narrower.
    FixedScroll,
}

impl PageWidthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PageWidthMode::Auto => "auto",
            PageWidthMode::Readable => "readable",
            PageWidthMode::FixedScroll => "fixed_scroll",
        }
    }
}

/// What the application opens on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartupMode {
    /// Reopen the most recently viewed documents.
    #[default]
    Recent,
    /// Start with an empty window.
    Empty,
}

impl StartupMode {
    pub fn as_str(self) -> &'static str {
        match self {
            StartupMode::Recent => "recent",
            StartupMode::Empty => "empty",
        }
    }
}

/// Base palette of a custom theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BaseTheme {
    Light,
    #[default]
    Dark,
}

impl BaseTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            BaseTheme::Light => "light",
            BaseTheme::Dark => "dark",
        }
    }
}

/// Custom theme: a base palette plus `#rrggbb` / `#rrggbbaa` overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomTheme {
    pub base: BaseTheme,
    pub colors: BTreeMap<String, String>,
}

impl Default for CustomTheme {
    fn default() -> Self {
        Self {
            base: BaseTheme::Dark,
            colors: BTreeMap::new(),
        }
    }
}

/// The persisted settings model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeMode,
    pub startup_mode: StartupMode,
    pub custom_theme: CustomTheme,
    pub scroll_lines: f32,
    /// Middle-click autoscroll speed multiplier (`0.5`..=`4.0`).
    pub autoscroll_speed: f32,
    pub font_size: f32,
    pub font_weight: u16,
    /// Show the current chapter as a floating pill at the top of the document
    /// while the reader has scrolled past it (desktop parity with Android).
    pub chapter_badge: bool,
    /// Animate wheel / keyboard scrolling with a short ease-out motion instead
    /// of jumping straight to the new offset.
    pub smooth_scroll: bool,
    /// Show dotfiles and dot-directories in the directory tree (heavy build
    /// directories such as `.git` and `node_modules` stay hidden).
    #[serde(default = "default_show_hidden_files")]
    pub show_hidden_files: bool,
    /// Soft-wrap code lines. `false` (the default) scrolls horizontally
    /// instead; new code tabs inherit this value.
    #[serde(default)]
    pub wrap_lines: bool,
    /// Tab stop width in columns for code views and fenced code blocks
    /// (`1..=16`, default `4`; common presets are `2`, `4`, `8`).
    #[serde(default = "default_tab_width")]
    pub tab_width: usize,
    /// Horizontal sizing of the Markdown document body.
    #[serde(default)]
    pub page_width: PageWidthMode,
    /// Render single newlines (CommonMark soft breaks) as real line breaks.
    #[serde(default)]
    pub hard_breaks: bool,
    /// Fetch and display `http(s)` remote images embedded in Markdown.
    /// Network access only runs on background workers and never blocks layout.
    #[serde(default = "default_true")]
    pub load_remote_images: bool,
    /// Command id -> key spec (`"Ctrl+Shift+K"`, `"F3"`, ...).
    ///
    /// An empty string means "unbound": the panel uses this when a key is
    /// reassigned to a different command.
    pub shortcuts: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            startup_mode: StartupMode::Recent,
            custom_theme: CustomTheme::default(),
            scroll_lines: SCROLL_LINES_DEFAULT,
            autoscroll_speed: AUTOSCROLL_SPEED_DEFAULT,
            font_size: FONT_SIZE_DEFAULT,
            font_weight: FONT_WEIGHT_DEFAULT,
            chapter_badge: true,
            smooth_scroll: true,
            show_hidden_files: default_show_hidden_files(),
            wrap_lines: false,
            tab_width: default_tab_width(),
            page_width: PageWidthMode::Auto,
            hard_breaks: false,
            load_remote_images: true,
            shortcuts: default_shortcuts(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_show_hidden_files() -> bool {
    true
}

fn default_tab_width() -> usize {
    TAB_WIDTH_DEFAULT
}

/// A command that can be bound to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandInfo {
    pub id: &'static str,
    /// Japanese label shown in the settings panel.
    pub label: &'static str,
    /// Default key spec.
    pub default: &'static str,
}

/// Every bindable command, in settings-panel order (`docs/spec.md` §6.2).
pub const COMMANDS: [CommandInfo; 21] = [
    CommandInfo {
        id: "open_file",
        label: "ファイルを開く",
        default: "Ctrl+O",
    },
    CommandInfo {
        id: "open_folder",
        label: "フォルダを開く",
        default: "Ctrl+Shift+O",
    },
    CommandInfo {
        id: "open_recent",
        label: "最近のアクセス",
        default: "Ctrl+H",
    },
    CommandInfo {
        id: "new_tab",
        label: "新規タブ",
        default: "Ctrl+T",
    },
    CommandInfo {
        id: "close_tab",
        label: "タブを閉じる",
        default: "Ctrl+W",
    },
    CommandInfo {
        id: "new_window",
        label: "ウィンドウ複製",
        default: "Ctrl+N",
    },
    CommandInfo {
        id: "next_tab",
        label: "次のタブ",
        default: "Ctrl+Tab",
    },
    CommandInfo {
        id: "prev_tab",
        label: "前のタブ",
        default: "Ctrl+Shift+Tab",
    },
    CommandInfo {
        id: "search",
        label: "検索",
        default: "Ctrl+F",
    },
    CommandInfo {
        id: "find_next",
        label: "次の一致",
        default: "F3",
    },
    CommandInfo {
        id: "find_prev",
        label: "前の一致",
        default: "Shift+F3",
    },
    CommandInfo {
        id: "copy",
        label: "コピー",
        default: "Ctrl+C",
    },
    CommandInfo {
        id: "select_all",
        label: "すべて選択",
        default: "Ctrl+A",
    },
    CommandInfo {
        id: "toggle_theme",
        label: "テーマ切替",
        default: "Alt+T",
    },
    CommandInfo {
        id: "zoom_in",
        label: "ズームイン",
        default: "Ctrl++",
    },
    CommandInfo {
        id: "zoom_out",
        label: "ズームアウト",
        default: "Ctrl+-",
    },
    CommandInfo {
        id: "zoom_reset",
        label: "ズームリセット",
        default: "Ctrl+0",
    },
    CommandInfo {
        id: "toggle_sidebar",
        label: "ドロワー開閉",
        default: "Ctrl+B",
    },
    CommandInfo {
        id: "toggle_outline",
        label: "ファイル / 目次切替",
        default: "Ctrl+Shift+B",
    },
    CommandInfo {
        id: "toggle_wrap",
        label: "折り返し切替",
        default: "Alt+Z",
    },
    CommandInfo {
        id: "settings",
        label: "設定",
        default: "Ctrl+,",
    },
];

/// Look up a command definition by id.
pub fn command_info(id: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|info| info.id == id)
}

/// Japanese label for a command id (falls back to the raw id).
pub fn command_label(id: &str) -> &'static str {
    command_info(id).map_or("", |info| info.label)
}

/// Default key spec for a command id.
pub fn default_shortcut(id: &str) -> Option<&'static str> {
    command_info(id).map(|info| info.default)
}

/// The complete default shortcut table.
pub fn default_shortcuts() -> BTreeMap<String, String> {
    COMMANDS
        .iter()
        .map(|info| (info.id.to_owned(), info.default.to_owned()))
        .collect()
}

// ---------------------------------------------------------------------------
// Key specs
// ---------------------------------------------------------------------------

/// A parse failure for [`KeySpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    Empty,
    UnknownKey(String),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyError::Empty => write!(f, "キーが指定されていません"),
            KeyError::UnknownKey(key) => write!(f, "不明なキーです: {key}"),
        }
    }
}

impl std::error::Error for KeyError {}

/// Modifier state passed in by the host application.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
}

impl KeyModifiers {
    pub fn new(ctrl: bool, shift: bool, alt: bool, super_key: bool) -> Self {
        Self {
            ctrl,
            shift,
            alt,
            super_key,
        }
    }
}

/// A normalized key binding (`"Ctrl+Shift+K"`, `"Alt+Z"`, `"F3"`, `"Ctrl+,"`).
///
/// Modifiers are normalized to `Ctrl` / `Shift` / `Alt` / `Super` order and key
/// names are lower-cased. `Cmd` is accepted as an alias for `Super` so macOS
/// style bindings can be shared between platforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
    /// Normalized key name: a single character or a named key such as
    /// `"escape"`, `"tab"`, `"pageup"` or `"f3"`.
    pub key: String,
}

impl KeySpec {
    /// Build a spec from an already-typed key name.
    ///
    /// Returns `None` when the name is empty or is not a recognizable key.
    pub fn new(ctrl: bool, shift: bool, alt: bool, super_key: bool, key: &str) -> Option<Self> {
        let key = normalize_key_name(key)?;
        Some(Self {
            ctrl,
            shift,
            alt,
            super_key,
            key,
        })
    }

    /// Parse a human-readable spec such as `"Ctrl+Shift+K"` or `"Cmd+,"`.
    pub fn parse(input: &str) -> Result<Self, KeyError> {
        let mut rest = input.trim();
        if rest.is_empty() {
            return Err(KeyError::Empty);
        }
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut super_key = false;
        while let Some(pos) = rest.find('+') {
            let name = rest[..pos].trim();
            if name.is_empty() {
                // A leading '+' is the key itself (`"+"` / `"Ctrl++"`).
                break;
            }
            let Some(modifier) = parse_modifier(name) else {
                break;
            };
            match modifier {
                Modifier::Ctrl => ctrl = true,
                Modifier::Shift => shift = true,
                Modifier::Alt => alt = true,
                Modifier::Super => super_key = true,
            }
            rest = &rest[pos + 1..];
            if rest.is_empty() {
                return Err(KeyError::Empty);
            }
        }
        let key = rest.trim();
        if key.is_empty() {
            return Err(KeyError::Empty);
        }
        let key = normalize_key_name(key).ok_or_else(|| KeyError::UnknownKey(key.to_owned()))?;
        Ok(Self {
            ctrl,
            shift,
            alt,
            super_key,
            key,
        })
    }

    /// Canonical form used for equality, conflict detection and lookups.
    ///
    /// `=` / `_` are treated as `+` / `-` so zoom shortcuts work on every
    /// layout, and Shift is ignored for those two symbols because the symbol
    /// itself already implies it (`Ctrl+Shift+=` on a US keyboard produces
    /// `+`). Every other punctuation key keeps its Shift state, so bindings
    /// such as `Ctrl+Shift+,` round-trip through saving, display and matching.
    pub fn canonical(&self) -> String {
        let key = canonical_key(&self.key);
        let shift = self.shift && !is_shift_implied_key(&key);
        let mut out = String::new();
        if self.ctrl {
            out.push_str("ctrl+");
        }
        if shift {
            out.push_str("shift+");
        }
        if self.alt {
            out.push_str("alt+");
        }
        if self.super_key {
            out.push_str("super+");
        }
        out.push_str(&key);
        out
    }

    /// Whether a key event (normalized key name + modifiers) triggers this
    /// binding.
    pub fn matches(&self, key: &str, mods: KeyModifiers) -> bool {
        let Some(other) = KeySpec::new(mods.ctrl, mods.shift, mods.alt, mods.super_key, key) else {
            return false;
        };
        self.canonical() == other.canonical()
    }

    /// Human-readable form (`"Ctrl+Shift+K"`).
    fn render(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        if self.super_key {
            out.push_str("Super+");
        }
        out.push_str(&display_key(&self.key));
        out
    }
}

impl std::fmt::Display for KeySpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.render())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Super,
}

fn parse_modifier(name: &str) -> Option<Modifier> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Modifier::Ctrl),
        "shift" => Some(Modifier::Shift),
        "alt" | "option" | "opt" => Some(Modifier::Alt),
        "super" | "meta" | "win" | "cmd" | "command" => Some(Modifier::Super),
        _ => None,
    }
}

/// Normalize a key name to its canonical lower-case form.
///
/// Returns `None` for unknown multi-character names (single characters are
/// always accepted, so layout-specific symbols still work).
pub fn normalize_key_name(raw: &str) -> Option<String> {
    let key = raw.trim();
    if key.is_empty() {
        return None;
    }
    let lower = key.to_lowercase();
    let named = match lower.as_str() {
        "esc" | "escape" => "escape",
        "enter" | "return" => "enter",
        "tab" => "tab",
        "space" | "spacebar" => "space",
        "backspace" | "back" => "backspace",
        "delete" | "del" => "delete",
        "insert" | "ins" => "insert",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" => "pageup",
        "pagedown" | "pgdn" => "pagedown",
        "arrowup" | "up" => "up",
        "arrowdown" | "down" => "down",
        "arrowleft" | "left" => "left",
        "arrowright" | "right" => "right",
        "printscreen" => "printscreen",
        "pause" => "pause",
        _ => {
            let mut chars = lower.chars();
            if let (Some(_), None) = (chars.next(), chars.next()) {
                return Some(lower);
            }
            if let Some(number) = lower.strip_prefix('f') {
                if let Ok(number) = number.parse::<u8>() {
                    if (1..=24).contains(&number) {
                        return Some(format!("f{number}"));
                    }
                }
            }
            return None;
        }
    };
    Some(named.to_owned())
}

fn canonical_key(key: &str) -> String {
    match key {
        "=" => "+".to_owned(),
        "_" => "-".to_owned(),
        other => other.to_owned(),
    }
}

fn is_shift_implied_key(key: &str) -> bool {
    matches!(key, "+" | "-")
}

fn display_key(key: &str) -> String {
    let named = match key {
        "escape" => Some("Escape"),
        "enter" => Some("Enter"),
        "tab" => Some("Tab"),
        "space" => Some("Space"),
        "backspace" => Some("Backspace"),
        "delete" => Some("Delete"),
        "insert" => Some("Insert"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" => Some("PageUp"),
        "pagedown" => Some("PageDown"),
        "up" => Some("Up"),
        "down" => Some("Down"),
        "left" => Some("Left"),
        "right" => Some("Right"),
        "printscreen" => Some("PrintScreen"),
        "pause" => Some("Pause"),
        _ => None,
    };
    if let Some(named) = named {
        return named.to_owned();
    }
    if let Some(number) = key.strip_prefix('f') {
        if number.parse::<u8>().is_ok() {
            return key.to_ascii_uppercase();
        }
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii_alphabetic() => ch.to_ascii_uppercase().to_string(),
        (Some(_), None) => key.to_owned(),
        _ => key.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

/// Parse `#rrggbb` or `#rrggbbaa` (the leading `#` is optional) into RGBA.
pub fn parse_hex_color(value: &str) -> Option<(u8, u8, u8, u8)> {
    let text = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if text.len() != 6 && text.len() != 8 {
        return None;
    }
    if !text.is_ascii() {
        return None;
    }
    let parse = |range: std::ops::Range<usize>| u8::from_str_radix(&text[range], 16).ok();
    let r = parse(0..2)?;
    let g = parse(2..4)?;
    let b = parse(4..6)?;
    let a = if text.len() == 8 { parse(6..8)? } else { 255 };
    Some((r, g, b, a))
}

/// Format RGBA as `#rrggbb` (or `#rrggbbaa` when not fully opaque).
pub fn format_hex_color((r, g, b, a): (u8, u8, u8, u8)) -> String {
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

// ---------------------------------------------------------------------------
// Settings validation / persistence
// ---------------------------------------------------------------------------

impl Settings {
    /// Clamp every value into its supported range and drop/replace unusable
    /// entries.
    ///
    /// * unknown command ids are dropped
    /// * invalid key specs fall back to the command's default
    /// * empty key specs are kept (explicitly unbound)
    /// * custom colors must parse as hex
    pub fn sanitized(mut self) -> Self {
        let defaults = Settings::default();
        if !self.scroll_lines.is_finite() {
            self.scroll_lines = defaults.scroll_lines;
        }
        self.scroll_lines = self.scroll_lines.clamp(SCROLL_LINES_MIN, SCROLL_LINES_MAX);
        if !self.autoscroll_speed.is_finite() {
            self.autoscroll_speed = defaults.autoscroll_speed;
        }
        self.autoscroll_speed = self
            .autoscroll_speed
            .clamp(AUTOSCROLL_SPEED_MIN, AUTOSCROLL_SPEED_MAX);
        if !self.font_size.is_finite() {
            self.font_size = defaults.font_size;
        }
        self.font_size = self.font_size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        self.font_weight = round_weight(self.font_weight);
        self.tab_width = sanitize_tab_width(self.tab_width);

        // Bindings the user already assigned. A default backfilled for a newly
        // added (or hand-removed) command must never steal one of these keys.
        let user_bindings: HashSet<String> = self
            .shortcuts
            .values()
            .filter_map(|value| KeySpec::parse(value).ok())
            .map(|spec| spec.canonical())
            .collect();
        let default_conflicts = |default: &str| {
            KeySpec::parse(default)
                .ok()
                .is_some_and(|spec| user_bindings.contains(&spec.canonical()))
        };
        let mut shortcuts = BTreeMap::new();
        for info in COMMANDS.iter() {
            let fallback = || {
                if default_conflicts(info.default) {
                    String::new()
                } else {
                    info.default.to_owned()
                }
            };
            let value = match self.shortcuts.get(info.id) {
                Some(value) if value.trim().is_empty() => String::new(),
                Some(value) => match KeySpec::parse(value) {
                    Ok(spec) => spec.to_string(),
                    Err(_) => fallback(),
                },
                None => fallback(),
            };
            shortcuts.insert(info.id.to_owned(), value);
        }
        self.shortcuts = shortcuts;

        self.custom_theme.colors = self
            .custom_theme
            .colors
            .iter()
            .filter_map(|(name, value)| {
                parse_hex_color(value).map(|color| (name.clone(), format_hex_color(color)))
            })
            .collect();
        self
    }

    /// Key spec of a command, if it is bound.
    pub fn shortcut_spec(&self, id: &str) -> Option<KeySpec> {
        let value = self.shortcuts.get(id)?;
        if value.trim().is_empty() {
            return None;
        }
        KeySpec::parse(value).ok()
    }

    /// Bindings that map more than one command to the same key.
    ///
    /// Returns `(formatted key, command ids)` sorted by key. The panel resolves
    /// conflicts on capture (later assignment wins); this helper also flags
    /// duplicates introduced by hand-editing the JSON.
    pub fn shortcut_conflicts(&self) -> Vec<(String, Vec<String>)> {
        let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, value) in &self.shortcuts {
            if value.trim().is_empty() {
                continue;
            }
            let Ok(spec) = KeySpec::parse(value) else {
                continue;
            };
            grouped
                .entry(spec.canonical())
                .or_default()
                .push(id.clone());
        }
        grouped
            .into_iter()
            .filter(|(_, ids)| ids.len() > 1)
            .map(|(canonical, ids)| {
                // Display the stored spelling of the first binding.
                let display = ids
                    .iter()
                    .find_map(|id| self.shortcuts.get(id))
                    .and_then(|value| KeySpec::parse(value).ok())
                    .map(|spec| spec.to_string())
                    .unwrap_or(canonical);
                (display, ids)
            })
            .collect()
    }

    /// Load settings, falling back to the defaults on any error.
    ///
    /// A missing file is not an error. The warning string is intended for
    /// logging / the settings panel status line.
    pub fn load(path: &Path) -> (Settings, Option<String>) {
        if !path.exists() {
            return (Settings::default(), None);
        }
        match Self::try_load(path) {
            Ok(settings) => (settings, None),
            Err(error) => (Settings::default(), Some(error)),
        }
    }

    /// Load settings without falling back on parse errors.
    ///
    /// Used by the hot-reload path: a broken external edit must keep the
    /// currently running settings, not reset them.
    pub fn try_load(path: &Path) -> Result<Settings, String> {
        let bytes = std::fs::read(path)
            .map_err(|error| format!("設定を読み込めません ({}): {error}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        // Editors on Windows may prepend a UTF-8 BOM; serde_json rejects it.
        let text = text.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            return Ok(Settings::default());
        }
        let settings: Settings = serde_json::from_str(text)
            .map_err(|error| format!("設定 JSON が不正です ({}): {error}", path.display()))?;
        Ok(settings.sanitized())
    }

    /// Persist the settings as pretty JSON, creating the parent directory.
    ///
    /// The write goes to a uniquely named temporary file next to `path` and is
    /// then renamed, so a crashed or concurrent write can never leave a
    /// truncated `settings.json`. A failed rename removes the temporary file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let temporary = temporary_save_path(path);
        if let Err(error) = std::fs::write(&temporary, json.as_bytes()) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(())
    }
}

/// Per-process counter that keeps concurrent temporary saves apart.
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn temporary_save_path_with_default(path: &Path, default_name: &str) -> PathBuf {
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| default_name.to_owned());
    let temporary = format!("{file_name}.{}.{sequence}.tmp", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(temporary),
        _ => PathBuf::from(temporary),
    }
}

/// Path of a uniquely named temporary file beside `path`.
///
/// The name embeds the process id and a monotonically increasing counter
/// (`settings.json.<pid>.<n>.tmp`), so two saves — in this process or in
/// another one — never race on the same temporary file.
pub fn temporary_save_path(path: &Path) -> PathBuf {
    temporary_save_path_with_default(path, "settings.json")
}

fn round_weight(weight: u16) -> u16 {
    let rounded = (f32::from(weight) / 100.0).round() * 100.0;
    (rounded as u16).clamp(FONT_WEIGHT_MIN, FONT_WEIGHT_MAX)
}

/// Default configuration file path.
///
/// * Windows: `%APPDATA%\qmdv\settings.json`
/// * other platforms: `$XDG_CONFIG_HOME/qmdv/settings.json` or
///   `~/.config/qmdv/settings.json`
pub fn config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(|base| PathBuf::from(base).join("qmdv").join("settings.json"))
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
        Some(base.join("qmdv").join("settings.json"))
    }
}

/// Convenience wrapper around [`config_path`] + [`Settings::load`].
pub fn load_default() -> (Settings, Option<String>) {
    match config_path() {
        Some(path) => Settings::load(&path),
        None => (
            Settings::default(),
            Some("設定ファイルの保存先を特定できません".to_owned()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        let unique = format!(
            "qmdv-settings-{}-{}-{name}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        path.push(unique);
        path
    }

    #[test]
    fn default_settings_match_the_specification() {
        let settings = Settings::default();
        assert_eq!(settings.theme, ThemeMode::System);
        assert_eq!(settings.scroll_lines, 3.0);
        assert_eq!(settings.autoscroll_speed, 2.0);
        assert_eq!(settings.font_size, 16.0);
        assert_eq!(settings.font_weight, 400);
        assert_eq!(settings.custom_theme.base, BaseTheme::Dark);
        assert!(settings.smooth_scroll);
        assert!(settings.show_hidden_files);
        assert!(!settings.wrap_lines);
        assert_eq!(settings.tab_width, 4);
        assert_eq!(settings.page_width, PageWidthMode::Auto);
        assert!(!settings.hard_breaks);
        assert!(settings.load_remote_images);
        assert_eq!(settings.shortcuts.len(), COMMANDS.len());
        assert_eq!(settings.shortcuts["open_file"], "Ctrl+O");
        assert_eq!(settings.shortcuts["open_recent"], "Ctrl+H");
        assert_eq!(settings.shortcuts["settings"], "Ctrl+,");
        assert!(settings.shortcut_conflicts().is_empty());
    }

    #[test]
    fn show_hidden_files_and_wrap_lines_are_backwards_compatible() {
        // Legacy files without the new fields keep the documented defaults:
        // hidden files shown, code wrapping off (horizontal scroll).
        let legacy = temp_path("wave2-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert!(loaded.show_hidden_files);
        assert!(!loaded.wrap_lines);
        assert_eq!(loaded.shortcuts["open_recent"], "Ctrl+H");
        let _ = std::fs::remove_file(&legacy);

        // Both toggles round-trip through settings.json.
        let path = temp_path("wave2-round-trip");
        let settings = Settings {
            show_hidden_files: false,
            wrap_lines: true,
            ..Settings::default()
        };
        settings.save(&path).expect("save");
        let (reloaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(!reloaded.show_hidden_files);
        assert!(reloaded.wrap_lines);
        assert_eq!(reloaded.shortcuts["open_recent"], "Ctrl+H");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn page_width_and_hard_breaks_are_backwards_compatible() {
        let legacy = temp_path("page-layout-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert_eq!(loaded.page_width, PageWidthMode::Auto);
        assert!(!loaded.hard_breaks);
        let _ = std::fs::remove_file(&legacy);

        assert_eq!(PageWidthMode::default(), PageWidthMode::Auto);
        assert_eq!(PageWidthMode::Auto.as_str(), "auto");
        assert_eq!(PageWidthMode::Readable.as_str(), "readable");
        assert_eq!(PageWidthMode::FixedScroll.as_str(), "fixed_scroll");

        for (mode, name) in [
            (PageWidthMode::Auto, "auto"),
            (PageWidthMode::Readable, "readable"),
            (PageWidthMode::FixedScroll, "fixed_scroll"),
        ] {
            let path = temp_path(&format!("page-width-{name}"));
            let settings = Settings {
                page_width: mode,
                hard_breaks: true,
                ..Settings::default()
            };
            settings.save(&path).expect("save");
            let text = std::fs::read_to_string(&path).expect("read back");
            assert!(
                text.contains(&format!("\"page_width\": \"{name}\"")),
                "serde must use snake_case: {text}"
            );
            let (reloaded, warning) = Settings::load(&path);
            assert!(warning.is_none());
            assert_eq!(reloaded.page_width, mode);
            assert!(reloaded.hard_breaks);
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn startup_mode_defaults_to_recent_and_has_stable_names() {
        assert_eq!(Settings::default().startup_mode, StartupMode::Recent);
        assert_eq!(StartupMode::Recent.as_str(), "recent");
        assert_eq!(StartupMode::Empty.as_str(), "empty");
    }

    #[test]
    fn startup_mode_round_trips_and_old_json_keeps_the_default() {
        let path = temp_path("startup-mode");
        let settings = Settings {
            startup_mode: StartupMode::Empty,
            ..Settings::default()
        };
        settings.save(&path).expect("save");
        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert_eq!(loaded.startup_mode, StartupMode::Empty);
        let _ = std::fs::remove_file(&path);

        let legacy = temp_path("startup-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert_eq!(loaded.startup_mode, StartupMode::Recent);
        let _ = std::fs::remove_file(&legacy);
    }

    #[test]
    fn chapter_badge_defaults_on_and_legacy_json_keeps_it() {
        assert!(Settings::default().chapter_badge);
        let path = temp_path("chapter-badge");
        let settings = Settings {
            chapter_badge: false,
            ..Settings::default()
        };
        settings.save(&path).expect("save");
        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(!loaded.chapter_badge);
        let _ = std::fs::remove_file(&path);

        let legacy = temp_path("chapter-badge-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert!(loaded.chapter_badge, "legacy JSON must keep the ON default");
        let _ = std::fs::remove_file(&legacy);
    }

    #[test]
    fn smooth_scroll_defaults_on_and_legacy_json_keeps_it() {
        assert!(Settings::default().smooth_scroll);
        let path = temp_path("smooth-scroll");
        let settings = Settings {
            smooth_scroll: false,
            ..Settings::default()
        };
        settings.save(&path).expect("save");
        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(!loaded.smooth_scroll);
        let _ = std::fs::remove_file(&path);

        let legacy = temp_path("smooth-scroll-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert!(loaded.smooth_scroll, "legacy JSON must keep the ON default");
        let _ = std::fs::remove_file(&legacy);
    }

    #[test]
    fn load_remote_images_defaults_on_and_legacy_json_keeps_it() {
        assert!(Settings::default().load_remote_images);
        let path = temp_path("load-remote-images");
        let settings = Settings {
            load_remote_images: false,
            ..Settings::default()
        };
        settings.save(&path).expect("save");
        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert!(!loaded.load_remote_images);
        let _ = std::fs::remove_file(&path);

        let legacy = temp_path("load-remote-images-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert!(
            loaded.load_remote_images,
            "legacy JSON must keep the ON default"
        );
        let _ = std::fs::remove_file(&legacy);
    }

    #[test]
    fn default_shortcuts_match_the_new_table() {
        let defaults = default_shortcuts();
        assert_eq!(COMMANDS.len(), 21);
        assert_eq!(defaults["open_file"], "Ctrl+O");
        assert_eq!(defaults["open_folder"], "Ctrl+Shift+O");
        assert_eq!(defaults["open_recent"], "Ctrl+H");
        assert_eq!(defaults["new_window"], "Ctrl+N");
        assert_eq!(defaults["toggle_outline"], "Ctrl+Shift+B");
        assert_eq!(defaults["toggle_theme"], "Alt+T");
        assert_eq!(defaults["toggle_sidebar"], "Ctrl+B");
        assert_eq!(defaults["settings"], "Ctrl+,");
        assert_eq!(command_label("new_window"), "ウィンドウ複製");
        assert_eq!(command_label("open_recent"), "最近のアクセス");
        assert!(Settings::default().shortcut_conflicts().is_empty());
    }

    #[test]
    fn key_specs_round_trip() {
        for spec in [
            "Ctrl+O",
            "Ctrl+Shift+K",
            "Alt+Z",
            "F3",
            "Shift+F3",
            "Ctrl+,",
            "Ctrl++",
            "Ctrl+-",
            "Ctrl+0",
            "Ctrl+Shift+Tab",
            "Escape",
        ] {
            let parsed = KeySpec::parse(spec).expect(spec);
            assert_eq!(parsed.to_string(), spec);
            let reparsed = KeySpec::parse(&parsed.to_string()).expect("reparse");
            assert_eq!(parsed, reparsed);
        }
    }

    #[test]
    fn modifier_order_and_case_are_normalized() {
        let spec = KeySpec::parse("shift+ctrl+k").unwrap();
        assert_eq!(spec.to_string(), "Ctrl+Shift+K");
        let spaced = KeySpec::parse(" ctrl + alt + z ").unwrap();
        assert_eq!(spaced.to_string(), "Ctrl+Alt+Z");
    }

    #[test]
    fn cmd_is_super() {
        let cmd = KeySpec::parse("Cmd+O").unwrap();
        let sup = KeySpec::parse("Super+O").unwrap();
        assert_eq!(cmd, sup);
        assert_eq!(cmd.to_string(), "Super+O");
        assert_eq!(cmd.canonical(), sup.canonical());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert_eq!(
            KeySpec::parse("Ctrl+Nope").unwrap_err(),
            KeyError::UnknownKey("Nope".to_owned())
        );
        assert_eq!(KeySpec::parse("   ").unwrap_err(), KeyError::Empty);
        assert_eq!(KeySpec::parse("Ctrl+").unwrap_err(), KeyError::Empty);
    }

    #[test]
    fn matching_handles_layout_aliases_and_shift_on_punctuation() {
        let zoom_in = KeySpec::parse("Ctrl++").unwrap();
        // US layout: Ctrl+Shift+= produces '+' with shift held.
        assert!(zoom_in.matches("+", KeyModifiers::new(true, true, false, false)));
        // Plain Ctrl+= is the unshifted spelling.
        assert!(zoom_in.matches("=", KeyModifiers::new(true, false, false, false)));
        assert!(!zoom_in.matches("+", KeyModifiers::default()));

        let toggle = KeySpec::parse("Ctrl+Shift+P").unwrap();
        assert!(toggle.matches("p", KeyModifiers::new(true, true, false, false)));
        assert!(!toggle.matches("p", KeyModifiers::new(true, false, false, false)));

        let next = KeySpec::parse("Ctrl+Tab").unwrap();
        assert!(next.matches("tab", KeyModifiers::new(true, false, false, false)));
        assert!(!next.matches("tab", KeyModifiers::new(true, true, false, false)));
    }

    #[test]
    fn shifted_punctuation_keys_round_trip_and_match() {
        // `Ctrl+Shift+,` must survive save → load → display → match. The event
        // side reports the logical `<` on a US layout; the app normalizes it to
        // `,` + Shift, which is what `matches` receives here.
        let spec = KeySpec::parse("Ctrl+Shift+,").expect("spec");
        assert_eq!(spec.to_string(), "Ctrl+Shift+,");
        assert_eq!(spec.canonical(), "ctrl+shift+,");
        assert!(spec.matches(",", KeyModifiers::new(true, true, false, false)));
        // Without Shift it is a different binding (the settings default).
        assert!(!spec.matches(",", KeyModifiers::new(true, false, false, false)));
        let plain = KeySpec::parse("Ctrl+,").expect("plain");
        assert!(plain.matches(",", KeyModifiers::new(true, false, false, false)));
        assert!(!plain.matches(",", KeyModifiers::new(true, true, false, false)));

        // `Ctrl++` / `Ctrl+=` keep matching each other (Shift implied by `+`).
        let zoom_in = KeySpec::parse("Ctrl++").expect("zoom");
        assert!(zoom_in.matches("+", KeyModifiers::new(true, true, false, false)));
        assert!(zoom_in.matches("=", KeyModifiers::new(true, false, false, false)));

        // Super (Cmd) is normalized but stays distinct from Ctrl in the spec.
        let cmd = KeySpec::parse("Cmd+Q").expect("cmd");
        assert_eq!(cmd.canonical(), "super+q");
        assert!(!cmd.matches("q", KeyModifiers::new(true, false, false, false)));
    }

    #[test]
    fn conflicts_are_detected() {
        let mut settings = Settings::default();
        settings
            .shortcuts
            .insert("close_tab".to_owned(), "Ctrl+Q".to_owned());
        settings
            .shortcuts
            .insert("new_tab".to_owned(), "Ctrl+Q".to_owned());
        let conflicts = settings.shortcut_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].0, "Ctrl+Q");
        assert_eq!(conflicts[0].1, vec!["close_tab", "new_tab"]);
    }

    #[test]
    fn sanitize_clamps_and_drops_unknown_entries() {
        let mut settings = Settings {
            scroll_lines: 100.0,
            autoscroll_speed: 100.0,
            font_size: 1.0,
            font_weight: 733,
            theme: ThemeMode::Custom,
            ..Settings::default()
        };
        settings
            .shortcuts
            .insert("open_file".to_owned(), "Ctrl+DefinitelyNotAKey".to_owned());
        settings
            .shortcuts
            .insert("not_a_command".to_owned(), "Ctrl+Y".to_owned());
        settings
            .shortcuts
            .insert("new_tab".to_owned(), "  ".to_owned());
        settings
            .custom_theme
            .colors
            .insert("background".to_owned(), "#ABCDEF".to_owned());
        settings
            .custom_theme
            .colors
            .insert("text".to_owned(), "not-a-color".to_owned());

        let settings = settings.sanitized();
        assert_eq!(settings.scroll_lines, SCROLL_LINES_MAX);
        assert_eq!(settings.autoscroll_speed, AUTOSCROLL_SPEED_MAX);
        assert_eq!(settings.font_size, FONT_SIZE_MIN);
        assert_eq!(settings.font_weight, 700);
        assert_eq!(settings.shortcuts["open_file"], "Ctrl+O");
        assert!(!settings.shortcuts.contains_key("not_a_command"));
        assert_eq!(settings.shortcuts["new_tab"], "");
        assert_eq!(
            settings.custom_theme.colors.get("background"),
            Some(&"#abcdef".to_owned())
        );
        assert!(!settings.custom_theme.colors.contains_key("text"));
    }

    #[test]
    fn sanitize_does_not_backfill_a_default_over_an_existing_binding() {
        let path = temp_path("shortcut-backfill");
        // An older settings file that predates the open_recent default and
        // already uses Ctrl+H for another command.
        std::fs::write(&path, br#"{"shortcuts":{"search":"Ctrl+H"}}"#).unwrap();
        let settings = Settings::try_load(&path).expect("load");
        let _ = std::fs::remove_file(&path);
        assert_eq!(settings.shortcuts["search"], "Ctrl+H");
        assert_eq!(
            settings.shortcuts["open_recent"], "",
            "backfilling open_recent must not steal the user's Ctrl+H binding"
        );
        assert!(settings.shortcut_conflicts().is_empty());
        // Commands whose default does not conflict are still backfilled.
        assert_eq!(settings.shortcuts["new_tab"], "Ctrl+T");
    }

    #[test]
    fn unbound_commands_stay_unbound_after_sanitize() {
        let mut settings = Settings::default();
        settings.shortcuts.insert("copy".to_owned(), String::new());
        let settings = settings.sanitized();
        assert_eq!(settings.shortcuts["copy"], "");
        assert!(settings.shortcut_spec("copy").is_none());
    }

    #[test]
    fn hex_colors_parse_rgb_and_rgba() {
        assert_eq!(parse_hex_color("#112233"), Some((0x11, 0x22, 0x33, 255)));
        assert_eq!(parse_hex_color("#11223344"), Some((0x11, 0x22, 0x33, 0x44)));
        assert_eq!(parse_hex_color("112233"), Some((0x11, 0x22, 0x33, 255)));
        assert_eq!(parse_hex_color("#11223"), None);
        assert_eq!(parse_hex_color("#112233445"), None);
        assert_eq!(parse_hex_color("#zzzzzz"), None);
        assert_eq!(format_hex_color((0x11, 0x22, 0x33, 255)), "#112233");
        assert_eq!(format_hex_color((0x11, 0x22, 0x33, 0x44)), "#11223344");
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_path("round-trip");
        let mut settings = Settings {
            theme: ThemeMode::Custom,
            scroll_lines: 5.5,
            font_size: 20.0,
            font_weight: 600,
            ..Settings::default()
        };
        settings.custom_theme.base = BaseTheme::Light;
        settings
            .custom_theme
            .colors
            .insert("background".to_owned(), "#101820".to_owned());
        settings
            .shortcuts
            .insert("search".to_owned(), "Ctrl+Shift+F".to_owned());
        settings.save(&path).expect("save");
        let (loaded, warning) = Settings::load(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, settings);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn temporary_save_paths_are_unique_and_beside_the_target() {
        let path = Path::new("config/qmdv/settings.json");
        let first = temporary_save_path(path);
        let second = temporary_save_path(path);
        assert_ne!(first, second, "every save needs its own temporary file");
        assert_eq!(first.parent(), path.parent());
        let name = first.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("settings.json."), "{name}");
        assert!(name.ends_with(".tmp"), "{name}");
        assert!(
            name.contains(&format!(".{}.", std::process::id())),
            "the process id keeps concurrent processes apart: {name}"
        );
        // A bare relative target has no parent directory component.
        let bare = temporary_save_path(Path::new("settings.json"));
        assert_eq!(bare.parent().map(|p| p.as_os_str().is_empty()), Some(true));
        assert!(
            bare.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".tmp")
        );
    }

    #[test]
    fn save_leaves_no_temporary_file_behind() {
        let path = temp_path("no-temp");
        Settings::default().save(&path).expect("save");
        assert!(path.exists());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let leftovers: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap())
            .expect("read temp dir")
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{name}."))
            })
            .map(|entry| entry.path())
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files must be renamed away: {leftovers:?}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_and_corrupt_files_fall_back_to_defaults() {
        let missing = temp_path("missing");
        let (settings, warning) = Settings::load(&missing);
        assert_eq!(settings, Settings::default());
        assert!(warning.is_none());

        let path = temp_path("corrupt");
        std::fs::write(&path, b"{ not json").unwrap();
        let (settings, warning) = Settings::load(&path);
        assert_eq!(settings, Settings::default());
        assert!(warning.is_some());
        assert!(Settings::try_load(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn partial_json_keeps_defaults_for_missing_fields() {
        let path = temp_path("partial");
        std::fs::write(&path, br#"{"font_size": 18.0}"#).unwrap();
        let settings = Settings::try_load(&path).expect("load");
        assert_eq!(settings.font_size, 18.0);
        assert_eq!(settings.theme, ThemeMode::System);
        assert_eq!(settings.shortcuts.len(), COMMANDS.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn tab_width_defaults_sanitizes_and_round_trips() {
        assert_eq!(Settings::default().tab_width, 4);
        assert_eq!(sanitize_tab_width(0), 4);
        assert_eq!(sanitize_tab_width(1), 1);
        assert_eq!(sanitize_tab_width(2), 2);
        assert_eq!(sanitize_tab_width(4), 4);
        assert_eq!(sanitize_tab_width(8), 8);
        assert_eq!(sanitize_tab_width(16), 16);
        assert_eq!(sanitize_tab_width(32), 16);

        let legacy = temp_path("tab-width-legacy");
        std::fs::write(&legacy, br#"{"font_size": 18.0}"#).unwrap();
        let loaded = Settings::try_load(&legacy).expect("load");
        assert_eq!(loaded.tab_width, 4);
        let _ = std::fs::remove_file(&legacy);

        for width in [2usize, 4, 8] {
            let path = temp_path(&format!("tab-width-{width}"));
            let settings = Settings {
                tab_width: width,
                ..Settings::default()
            };
            settings.save(&path).expect("save");
            let (reloaded, warning) = Settings::load(&path);
            assert!(warning.is_none());
            assert_eq!(reloaded.tab_width, width);
            let _ = std::fs::remove_file(&path);
        }

        let clamped_zero = Settings {
            tab_width: 0,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(clamped_zero.tab_width, 4);

        let clamped_high = Settings {
            tab_width: 99,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(clamped_high.tab_width, TAB_WIDTH_MAX);
    }

    #[test]
    fn utf8_bom_is_accepted() {
        let path = temp_path("bom");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(br#"{"font_size": 18.0}"#);
        std::fs::write(&path, bytes).unwrap();
        let settings = Settings::try_load(&path).expect("load");
        assert_eq!(settings.font_size, 18.0);
        let _ = std::fs::remove_file(&path);
    }
}

//! qmdv のコードビュー確認用サンプル。
//!
//! このファイルは Phase 3a のシンタックスハイライト・行番号ガター・
//! 折り返し（Alt+Z）・水平スクロールの動作確認に使う。
//! 200〜400 行程度の現実的な Rust コードと日本語コメントを含む。

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// ビューアが扱うタブの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabKind {
    /// Markdown を描画するタブ。
    Markdown,
    /// ソースコードを等幅フォントで表示するタブ。
    Code,
    /// 読み込みに失敗したファイル。
    Error,
}

impl fmt::Display for TabKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            TabKind::Markdown => "markdown",
            TabKind::Code => "code",
            TabKind::Error => "error",
        };
        f.write_str(name)
    }
}

/// 1 つのタブが保持する表示状態。
#[derive(Debug, Clone)]
pub struct TabState {
    pub id: u64,
    pub kind: TabKind,
    pub path: Option<PathBuf>,
    pub scroll_y: f32,
    pub wrap: bool,
    pub title: String,
}

impl TabState {
    /// 新しいタブ状態を作る。既定では折り返し ON。
    pub fn new(id: u64, kind: TabKind, path: Option<PathBuf>) -> Self {
        let title = path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("Untitled {id}"));
        Self {
            id,
            kind,
            path,
            scroll_y: 0.0,
            wrap: true,
            title,
        }
    }

    /// 折り返しを切り替える。横スクロール位置もリセットする。
    pub fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        if self.wrap {
            self.scroll_y = self.scroll_y.max(0.0);
        }
    }

    /// タブの下に表示する短い説明。
    pub fn describe(&self) -> String {
        format!(
            "{} (kind={}, wrap={}, scroll={:.1})",
            self.title, self.kind, self.wrap, self.scroll_y
        )
    }
}

/// ハイライト結果のキャッシュキー。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub path: PathBuf,
    pub content_hash: u64,
    pub dark: bool,
}

impl CacheKey {
    pub fn new(path: impl Into<PathBuf>, content: &str, dark: bool) -> Self {
        Self {
            path: path.into(),
            content_hash: fnv1a(content.as_bytes()),
            dark,
        }
    }
}

/// FNV-1a の 64 ビットハッシュ。依存を増やさずに内容比較するために使う。
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// ファイルサイズに応じたハイライト戦略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightMode {
    /// 全行のトークン範囲を保持する。
    Full,
    /// 100 行ごとのチェックポイントだけを保持する。
    Checkpointed,
    /// 巨大すぎるので色を付けない。
    Disabled,
}

impl HighlightMode {
    /// 2 MiB 以下は全行、16 MiB 以下はチェックポイント、それ以上は無効。
    pub fn for_size(bytes: usize) -> Self {
        const FULL: usize = 2 * 1024 * 1024;
        const CHECKPOINT: usize = 16 * 1024 * 1024;
        if bytes <= FULL {
            HighlightMode::Full
        } else if bytes <= CHECKPOINT {
            HighlightMode::Checkpointed
        } else {
            HighlightMode::Disabled
        }
    }

    pub fn is_highlighted(self) -> bool {
        !matches!(self, HighlightMode::Disabled)
    }
}

/// 行番号ガターの幅を計算する。
pub fn gutter_width(line_count: usize, font_size: f32) -> f32 {
    let digits = line_count.max(1).to_string().len();
    let advance = font_size * 0.6;
    (digits as f32 * advance + 16.0).max(32.0)
}

/// タブ文字を 4 桁のタブストップでスペースに展開する。
pub fn expand_tabs(line: &str) -> String {
    const TAB_WIDTH: usize = 4;
    let mut out = String::with_capacity(line.len());
    let mut column = 0usize;
    for ch in line.chars() {
        if ch == '\t' {
            let spaces = TAB_WIDTH - (column % TAB_WIDTH);
            out.extend(std::iter::repeat(' ').take(spaces));
            column += spaces;
        } else {
            out.push(ch);
            column += if ch.is_ascii() { 1 } else { 2 };
        }
    }
    out
}

/// 起動時間の簡易統計。
#[derive(Debug, Default)]
pub struct StartupStats {
    samples: Vec<Duration>,
}

impl StartupStats {
    pub fn record(&mut self, elapsed: Duration) {
        self.samples.push(elapsed);
    }

    pub fn average_ms(&self) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let total: f64 = self.samples.iter().map(|d| d.as_secs_f64()).sum();
        total * 1000.0 / self.samples.len() as f64
    }
}

/// 言語ごとの表示設定。
#[derive(Debug, Clone)]
pub struct Language {
    pub name: String,
    pub extensions: Vec<String>,
    pub line_comment: Option<String>,
}

impl Language {
    pub fn rust() -> Self {
        Self {
            name: "Rust".to_owned(),
            extensions: vec!["rs".to_owned()],
            line_comment: Some("//".to_owned()),
        }
    }

    pub fn matches(&self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        self.extensions
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(ext))
    }

    /// コメント記号を含む行かどうか（テスト用の素朴な判定）。
    pub fn is_comment(&self, line: &str) -> bool {
        let Some(marker) = self.line_comment.as_deref() else {
            return false;
        };
        line.trim_start().starts_with(marker)
    }
}

/// 折り返し行のインデックスを返す（テスト用の単純な実装）。
pub fn wrapped_row_count(columns: usize, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    columns.div_ceil(width).max(1)
}

/// 文字列を指定幅で省略する。
pub fn truncate(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// ビューア全体の状態。
#[derive(Debug, Default)]
pub struct Viewer {
    pub tabs: Vec<TabState>,
    pub active: Option<u64>,
    pub languages: Vec<Language>,
    pub stats: StartupStats,
}

impl Viewer {
    pub fn with_languages() -> Self {
        Self {
            languages: vec![Language::rust()],
            ..Self::default()
        }
    }

    pub fn open(&mut self, tab: TabState) {
        self.active = Some(tab.id);
        self.tabs.push(tab);
    }

    pub fn active_tab(&self) -> Option<&TabState> {
        let id = self.active?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn close(&mut self, id: u64) -> bool {
        let Some(position) = self.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        self.tabs.remove(position);
        if self.active == Some(id) {
            self.active = self
                .tabs
                .get(position.min(self.tabs.len().saturating_sub(1)))
                .map(|tab| tab.id);
        }
        true
    }

    pub fn language_for(&self, path: &Path) -> Option<&Language> {
        self.languages.iter().find(|language| language.matches(path))
    }
}

/// 設定ファイルの内容（TOML 風の最小実装）。
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub theme: String,
    pub font_size: f32,
    pub wrap: bool,
    pub tab_width: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "light".to_owned(),
            font_size: 16.0,
            wrap: true,
            tab_width: 4,
        }
    }
}

impl Config {
    /// ごく簡単な `key = value` パーサ。実運用では toml crate を使う。
    pub fn parse(input: &str) -> Self {
        let mut config = Config::default();
        for line in input.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim().trim_matches('"');
            match key {
                "theme" => config.theme = value.to_owned(),
                "font_size" => config.font_size = value.parse().unwrap_or(config.font_size),
                "wrap" => config.wrap = value.parse().unwrap_or(config.wrap),
                "tab_width" => config.tab_width = value.parse().unwrap_or(config.tab_width),
                _ => {}
            }
        }
        config
    }
}

fn main() {
    let mut viewer = Viewer::with_languages();
    viewer.open(TabState::new(
        1,
        TabKind::Markdown,
        Some(PathBuf::from("README.md")),
    ));
    viewer.open(TabState::new(
        2,
        TabKind::Code,
        Some(PathBuf::from("src/main.rs")),
    ));
    viewer.stats.record(Duration::from_millis(62));

    for tab in &viewer.tabs {
        println!("{}", tab.describe());
    }
    println!("startup average: {:.2} ms", viewer.stats.average_ms());
    println!("gutter width: {:.1}px", gutter_width(12_345, 16.0));
    println!("wrapped rows: {}", wrapped_row_count(240, 80));
    println!("truncated: {}", truncate("qmdv は閲覧に特化したビューアです", 12));

    let config = Config::parse("theme = \"dark\"\nfont_size = 18\nwrap = false\n");
    println!("config: {config:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_mode_thresholds() {
        assert_eq!(HighlightMode::for_size(0), HighlightMode::Full);
        assert_eq!(
            HighlightMode::for_size(2 * 1024 * 1024),
            HighlightMode::Full
        );
        assert_eq!(
            HighlightMode::for_size(2 * 1024 * 1024 + 1),
            HighlightMode::Checkpointed
        );
        assert_eq!(
            HighlightMode::for_size(16 * 1024 * 1024 + 1),
            HighlightMode::Disabled
        );
    }

    #[test]
    fn tabs_expand_at_four_columns() {
        assert_eq!(expand_tabs("\tx"), "    x");
        assert_eq!(expand_tabs("ab\tx"), "ab  x");
        assert_eq!(expand_tabs("日本語\tx"), "日本語  x");
    }

    #[test]
    fn closes_the_active_tab_and_selects_a_neighbour() {
        let mut viewer = Viewer::default();
        viewer.open(TabState::new(1, TabKind::Markdown, None));
        viewer.open(TabState::new(2, TabKind::Code, None));
        assert_eq!(viewer.active, Some(2));
        assert!(viewer.close(2));
        assert_eq!(viewer.active, Some(1));
        assert!(!viewer.close(99));
    }

    #[test]
    fn parses_config_values() {
        let config = Config::parse("# comment\ntheme = \"dark\"\nfont_size = 18\nwrap = false\n");
        assert_eq!(config.theme, "dark");
        assert!((config.font_size - 18.0).abs() < f32::EPSILON);
        assert!(!config.wrap);
    }

    #[test]
    fn language_detection_is_case_insensitive() {
        let language = Language::rust();
        assert!(language.matches(Path::new("main.rs")));
        assert!(language.matches(Path::new("MAIN.RS")));
        assert!(!language.matches(Path::new("main.py")));
        assert!(language.is_comment("  // コメント"));
        assert!(!language.is_comment("let x = 1;"));
    }

    #[test]
    fn truncation_keeps_the_ellipsis() {
        assert_eq!(truncate("abcdef", 3), "abc…");
        assert_eq!(truncate("ab", 5), "ab");
    }

    #[test]
    fn wrapping_never_returns_zero_rows() {
        assert_eq!(wrapped_row_count(0, 80), 1);
        assert_eq!(wrapped_row_count(80, 80), 1);
        assert_eq!(wrapped_row_count(81, 80), 2);
        assert_eq!(wrapped_row_count(10, 0), 1);
    }
}

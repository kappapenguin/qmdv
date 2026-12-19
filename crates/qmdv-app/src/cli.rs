//! Command-line parsing, launch planning, help text, and welcome document.

use std::path::{Path, PathBuf};

use qmdv_core::settings::StartupMode;

pub(crate) const USAGE: &str = "usage: qmdv [<file>|<dir> ...] [--bench-startup <file>] [--bench-steady <file>] [--help] [--version]
       qmdv (no arguments): starts with the settings startup mode (recent | empty)";
/// Built-in Markdown shown when qmdv starts without a file.
pub(crate) const WELCOME_MD: &str = r#"# qmdv へようこそ

qmdv は Markdown とコードの**閲覧に特化した**軽量ビューアです。

## 起動方法

- `qmdv <file>` — ファイルを開く
- `qmdv <dir>` / `qmdv .` — フォルダをツリーに表示（`README.md` があれば開く）
- `qmdv`（引数なし）— 設定の**起動モード**に従います
  - `recent`: 「最近のアクセス」から再開（既定）
  - `empty`: カレントディレクトリのツリーなしで開始

## ツールバー（5 ボタン）

- ファイルを開く — `Ctrl+O`
- フォルダを開く — `Ctrl+Shift+O`
- 最近のアクセス — `Ctrl+H`
- ウィンドウ複製 — `Ctrl+N`（タブ・ツリーを丸ごと複製）
- 設定 — `Ctrl+,`

ツリーの右端のボタンでドロワーを閉じ、閉じたあとはタブバー左端の
ボタンで開き直せます。ボタンにカーソルを合わせるとツールチップが出ます。

## 主な操作

| 操作 | キー |
| --- | --- |
| タブ切替 | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| タブを閉じる | `Ctrl+W` / 中クリック |
| 検索 | `Ctrl+F`（`F3` / `Shift+F3` で前後の一致） |
| ツリー / アウトライン切替 | `Ctrl+Shift+B` |
| ドロワー開閉 | `Ctrl+B` |
| テーマ切替 | `Alt+T` |
| ズーム | `Ctrl++` / `Ctrl+-` / `Ctrl+0` |
| コードの折り返し | `Alt+Z` |
| 設定パネル（テーマ / 起動モード / フォント / ショートカット） | `Ctrl+,` |

検索バーには前へ / 次へ / 閉じるボタンがあります。Markdown のコードブロック
右上のアイコンで中身をクリップボードへコピーできます。中ボタン長押しで
自動スクロール、短い中クリックは従来どおりのトグルです。

本文はドラッグで選択でき、`Shift+クリック`で拡張、ダブルクリックで単語、
トリプルクリックで行を選択します。上下端までドラッグすると自動スクロールして
選択を継続します。

左のツリーからファイルを選ぶと、タブで開きます。
"#;

/// Syntactically parsed command line (no filesystem access).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Cli {
    /// Positional arguments: files and/or directories, in command-line order.
    pub(crate) paths: Vec<PathBuf>,
    /// `--bench-startup` / `--bench-steady` was given.
    pub(crate) bench: bool,
    /// `--bench-steady`: also report RAM after the steady-state delay.
    pub(crate) steady: bool,
    /// The file following `--bench-startup`, when present.
    pub(crate) bench_path: Option<PathBuf>,
    pub(crate) help: bool,
    pub(crate) version: bool,
}

/// Parse command-line arguments. Unknown options are rejected.
pub(crate) fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--help" | "-h" => {
                cli.help = true;
                i += 1;
            }
            "--version" | "-V" => {
                cli.version = true;
                i += 1;
            }
            "--bench-startup" | "--bench-steady" => {
                cli.bench = true;
                cli.steady |= arg == "--bench-steady";
                // The file may follow the flag (`--bench-startup a.md`) or be
                // given positionally (`a.md --bench-startup`).
                match args.get(i + 1) {
                    Some(next) if !next.starts_with('-') => {
                        cli.bench_path = Some(PathBuf::from(next));
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option {other}"));
            }
            other => {
                cli.paths.push(PathBuf::from(other));
                i += 1;
            }
        }
    }
    Ok(cli)
}

/// What a normal launch opens: the initial tabs, the sidebar root and the
/// "最近のアクセス" view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Launch {
    pub(crate) files: Vec<PathBuf>,
    pub(crate) root: Option<PathBuf>,
    pub(crate) show_recent: bool,
}

/// Resolve a possibly relative command-line path against `cwd`.
pub(crate) fn resolve_path(cwd: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// First `README.md` (case-insensitive) directly inside `dir`.
///
/// A directory named `readme.md` is not a document: only regular files are
/// considered, so opening a folder never tries to load a directory as Markdown.
pub(crate) fn find_readme(dir: &Path) -> Option<PathBuf> {
    let mut matches: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("readme.md")
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    matches.sort();
    matches.into_iter().next()
}

/// Decide which files to open and which directory the sidebar should show.
///
/// A directory argument becomes the tree root; when it is the only argument
/// and contains a `README.md`, that file is opened instead of the welcome tab.
/// With no arguments the settings startup mode decides between the recent
/// history view and an empty window.
pub(crate) fn plan_launch(cli: &Cli, cwd: &Path, startup_mode: StartupMode) -> Launch {
    if cli.bench {
        // The benchmark always measures one file (the flag argument wins).
        if let Some(raw) = cli
            .bench_path
            .clone()
            .or_else(|| cli.paths.first().cloned())
        {
            let path = resolve_path(cwd, raw);
            let root = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cwd.to_path_buf());
            return Launch {
                files: vec![path],
                root: Some(root),
                show_recent: false,
            };
        }
        return Launch {
            files: Vec::new(),
            root: Some(cwd.to_path_buf()),
            show_recent: false,
        };
    }

    if cli.paths.is_empty() {
        return Launch {
            files: Vec::new(),
            root: None,
            show_recent: startup_mode == StartupMode::Recent,
        };
    }

    let mut files = Vec::new();
    let mut dir: Option<PathBuf> = None;
    for raw in &cli.paths {
        let path = resolve_path(cwd, raw.clone());
        if path.is_dir() {
            // Several directories: the first one wins as the tree root.
            if dir.is_none() {
                dir = Some(path);
            }
        } else {
            files.push(path);
        }
    }
    let root = if let Some(dir) = &dir {
        dir.clone()
    } else if let Some(parent) = files.first().and_then(|path| path.parent()) {
        parent.to_path_buf()
    } else {
        cwd.to_path_buf()
    };
    if files.is_empty() {
        if let Some(readme) = dir.as_deref().and_then(find_readme) {
            files.push(readme);
        }
    }
    Launch {
        files,
        root: Some(root),
        show_recent: false,
    }
}

/// Whether the launch needs a console for CLI output.
///
/// Any dash-prefixed argument counts, so the "unknown option" error branch can
/// attach to the launching terminal and actually show its message (GUI
/// subsystem builds have no console otherwise).
pub(crate) fn args_want_console(args: &[String]) -> bool {
    args.iter().any(|arg| arg.starts_with('-'))
}

/// Reattach to the launching terminal so `--bench-startup` / `--help` /
/// `--version` can print even though the binary is a GUI-subsystem app.
///
/// Platform exception (see AGENTS.md): this is the only Windows console API
/// use in the app layer; it stays confined to this function.
#[cfg(windows)]
pub(crate) fn ensure_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleWindow,
    };
    // SAFETY: both calls are process-global console queries/attachments with
    // no pointers or lifetime requirements.
    unsafe {
        if GetConsoleWindow().is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn ensure_console() {}

pub(crate) fn print_help() {
    println!("qmdv {} - Quick Markdown Viewer", env!("CARGO_PKG_VERSION"));
    println!();
    println!("{USAGE}");
    println!();
    println!("  <file> ...          open files as tabs");
    println!("  <dir>, .            use a directory as the sidebar tree");
    println!("                      (opens its README.md when present)");
    println!("  (no arguments)      use the startup mode from settings:");
    println!("                      recent (最近のアクセス) or empty (ツリーなし)");
    println!("  --bench-startup <f> measure startup for <f> and exit");
    println!("  --bench-steady <f>  also report steady-state RAM after 2.5 s");
    println!("  --help              show this help and exit");
    println!("  --version           show the version and exit");
}

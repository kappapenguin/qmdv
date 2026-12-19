use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// Owns a temporary directory and removes it on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("qmdv-app-{tag}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn parse_args_accepts_files_directories_and_flags() {
    let cli = parse_args(&args(&[])).unwrap();
    assert!(cli.paths.is_empty());
    assert!(!cli.bench && !cli.help && !cli.version);

    let cli = parse_args(&args(&["a.md", "b.rs"])).unwrap();
    assert_eq!(
        cli.paths,
        vec![PathBuf::from("a.md"), PathBuf::from("b.rs")]
    );

    let cli = parse_args(&args(&["--bench-startup", "sample.md"])).unwrap();
    assert!(cli.bench);
    assert!(!cli.steady);
    assert_eq!(cli.bench_path, Some(PathBuf::from("sample.md")));
    assert!(cli.paths.is_empty());

    let cli = parse_args(&args(&["--bench-steady", "sample.md"])).unwrap();
    assert!(cli.bench);
    assert!(cli.steady);
    assert_eq!(cli.bench_path, Some(PathBuf::from("sample.md")));

    // A positional file before the flag is still the benchmark target.
    let cli = parse_args(&args(&["sample.md", "--bench-startup"])).unwrap();
    assert!(cli.bench);
    assert_eq!(cli.bench_path, None);
    assert_eq!(cli.paths, vec![PathBuf::from("sample.md")]);

    assert!(parse_args(&args(&["--help"])).unwrap().help);
    assert!(parse_args(&args(&["--version"])).unwrap().version);
    assert!(parse_args(&args(&["--unknown"])).is_err());
}

#[test]
fn plan_launch_uses_a_directory_argument_as_the_tree_root() {
    let temp = TempDir::new("launch-dir");
    let docs = temp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("readme.MD"), "# docs\n").unwrap();

    let cli = Cli {
        paths: vec![docs.clone()],
        ..Cli::default()
    };
    let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
    assert_eq!(launch.root, Some(docs.clone()));
    assert_eq!(launch.files, vec![docs.join("readme.MD")]);
    assert!(!launch.show_recent);

    let plain = TempDir::new("launch-empty-dir");
    let cli = Cli {
        paths: vec![plain.path().to_path_buf()],
        ..Cli::default()
    };
    let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
    assert_eq!(launch.root, Some(plain.path().to_path_buf()));
    assert!(launch.files.is_empty(), "no README: welcome tab instead");
    assert!(!launch.show_recent);
}

#[test]
fn plan_launch_opens_multiple_files_with_the_first_parent_as_root() {
    let temp = TempDir::new("launch-files");
    let docs = temp.path().join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let first = temp.path().join("a.md");
    let second = docs.join("b.md");
    std::fs::write(&first, "# a\n").unwrap();
    std::fs::write(&second, "# b\n").unwrap();

    let cli = Cli {
        paths: vec![first.clone(), second.clone()],
        ..Cli::default()
    };
    let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
    assert_eq!(launch.files, vec![first, second]);
    assert_eq!(launch.root, Some(temp.path().to_path_buf()));
    assert!(!launch.show_recent);
}

#[test]
fn plan_launch_without_arguments_uses_the_startup_mode() {
    let temp = TempDir::new("launch-cwd");
    let recent = plan_launch(&Cli::default(), temp.path(), StartupMode::Recent);
    assert!(recent.files.is_empty());
    assert_eq!(recent.root, None);
    assert!(recent.show_recent);

    let empty = plan_launch(&Cli::default(), temp.path(), StartupMode::Empty);
    assert!(empty.files.is_empty());
    assert_eq!(empty.root, None);
    assert!(!empty.show_recent);
}

#[test]
fn recent_launch_plan_skips_the_welcome_tab() {
    let temp = TempDir::new("launch-recent-welcome");
    let launch = plan_launch(&Cli::default(), temp.path(), StartupMode::Recent);
    assert!(launch.files.is_empty());
    assert!(launch.show_recent);
    assert!(!welcome_tab_needed(
        launch.files.is_empty(),
        launch.show_recent
    ));
}

#[test]
fn plan_launch_benchmark_targets_one_file() {
    let temp = TempDir::new("launch-bench");
    let cli = Cli {
        bench: true,
        bench_path: Some(PathBuf::from("sample.md")),
        ..Cli::default()
    };
    let launch = plan_launch(&cli, temp.path(), StartupMode::Recent);
    assert_eq!(launch.files, vec![temp.path().join("sample.md")]);
    assert_eq!(launch.root, Some(temp.path().to_path_buf()));
    assert!(!launch.show_recent);
}

#[test]
fn args_want_console_only_for_cli_modes() {
    assert!(args_want_console(&args(&["--bench-startup", "a.md"])));
    assert!(args_want_console(&args(&["--help"])));
    assert!(args_want_console(&args(&["-h"])));
    assert!(args_want_console(&args(&["--version"])));
    // Unknown options must attach the console so the error is visible.
    assert!(args_want_console(&args(&["--unknown"])));
    assert!(args_want_console(&args(&["a.md", "-x"])));
    assert!(!args_want_console(&args(&[])));
    assert!(!args_want_console(&args(&["a.md"])));
    assert!(!args_want_console(&args(&["."])));
}

#[test]
fn document_load_generations_discard_stale_jobs() {
    let path = PathBuf::from("docs/huge.md");
    let mut pending = HashMap::new();
    pending.insert(normalize_path_key(&path), 7);
    assert!(is_current_load(&pending, &path, 7));
    // An older job for the same path (tab closed/reopened) is stale.
    assert!(!is_current_load(&pending, &path, 6));
    // Another path's generation never matches.
    assert!(!is_current_load(&pending, Path::new("other.md"), 7));
    // Once the request was consumed nothing matches.
    pending.remove(&normalize_path_key(&path));
    assert!(!is_current_load(&pending, &path, 7));
}

#[test]
fn only_files_above_the_async_threshold_use_the_background_loader() {
    let temp = TempDir::new("async-threshold");
    let small = temp.path().join("small.md");
    let large = temp.path().join("large.md");
    std::fs::write(&small, "# small\n").unwrap();
    std::fs::write(&large, vec![b'a'; ASYNC_LOAD_BYTES as usize + 1]).unwrap();

    assert!(!is_large_file(&small));
    assert!(is_large_file(&large));
    // A missing path is not large: the sync path turns it into an error tab.
    assert!(!is_large_file(&temp.path().join("missing.md")));
}

#[test]
fn sidebar_wheel_scrolls_in_wheel_direction() {
    let row = 22.0;
    assert_eq!(sidebar_scroll_delta(0.0, row), 0.0);
    // `dy` is positive for wheel-down (document scroll convention).
    assert_eq!(sidebar_scroll_delta(1.0, row), row * 3.0);
    assert_eq!(sidebar_scroll_delta(-1.0, row), -row * 3.0);
    assert!(sidebar_scroll_delta(0.25, row) > 0.0);
    assert!(sidebar_scroll_delta(-0.25, row) < 0.0);
}

fn search_ui_with(doc: &qmdv_core::doc::Document, query: &str) -> SearchUi {
    let mut ui = SearchUi::default();
    assert!(ui.begin());
    ui.refresh(Some(doc));
    for ch in query.chars() {
        ui.push(ch);
    }
    ui
}

#[test]
fn search_index_is_released_and_rebuilt_after_a_tab_switch() {
    use qmdv_core::doc::Document;
    let first = Document::parse("alpha alpha\n");
    let second = Document::parse("beta alpha\n");
    let mut ui = search_ui_with(&first, "alpha");
    assert_eq!(ui.matches.len(), 2);
    assert_eq!(ui.current, Some(0));

    // Closing the bar keeps the query but releases the (large) index.
    ui.close();
    assert!(ui.index.is_none());
    assert_eq!(ui.query(), "alpha");
    assert!(ui.matches.is_empty());

    // F3 after the switch rebuilds against the new document.
    assert!(ui.ensure_index(Some(&second)));
    assert_eq!(ui.query(), "alpha");
    assert_eq!(ui.matches.len(), 1);
    assert!(ui.index.is_some());
}

#[test]
fn reopening_the_search_bar_does_not_reset_the_current_match() {
    use qmdv_core::doc::Document;
    let doc = Document::parse("a b a b a\n");
    let mut ui = search_ui_with(&doc, "a");
    ui.step(true);
    let current = ui.current;
    assert!(current.is_some());

    // Ctrl+F while already open: focus only, cursor is preserved.
    assert!(!ui.begin());
    assert_eq!(ui.current, current);
}

#[test]
fn search_options_case_whole_word_and_regex_error() {
    use qmdv_core::doc::Document;
    let doc = Document::parse("Foo foo foobar FOO_1\n");
    let mut ui = search_ui_with(&doc, "foo");
    // Default: case-insensitive substring -> Foo, foo, foobar, FOO_1
    assert_eq!(ui.matches.len(), 4);
    assert!(ui.error.is_none());

    // Case-sensitive -> foo, foobar
    ui.toggle_case_sensitive();
    assert_eq!(ui.matches.len(), 2);

    // Whole word -> only standalone `foo`
    ui.toggle_whole_word();
    assert_eq!(ui.matches.len(), 1);

    // Regex syntax error sets `error` cleanly without panicking.
    ui.toggle_whole_word();
    ui.toggle_case_sensitive();
    ui.toggle_regex();
    ui.query = SearchQuery::new("[unclosed");
    ui.recompute();
    assert!(ui.matches.is_empty());
    assert!(ui.error.is_some());
    assert_eq!(ui.status(), ui.error.clone().unwrap());

    // Valid regex matches `FOO_1`.
    ui.query = SearchQuery::new(r"FOO_\d+");
    ui.recompute();
    assert!(ui.error.is_none());
    assert_eq!(ui.matches.len(), 1);
}

#[test]
fn file_and_custom_schemes_classify_as_external_and_tab_width_syncs() {
    for url in [
        "file:///C:/docs/readme.md",
        "vscode://file/C:/docs/readme.md:10:1",
        "https://example.com/",
    ] {
        assert_eq!(
            classify_link(url, Path::new("docs")),
            LinkTarget::External(url.to_owned())
        );
    }
    assert_eq!(
        classify_link("javascript:alert(1)", Path::new("docs")),
        LinkTarget::None
    );

    let renderer = renderer_for_settings(false, PageWidthMode::Auto, false, true, 2);
    assert_eq!(renderer.tab_width(), 2);
    let renderer = renderer_for_settings(false, PageWidthMode::Auto, false, true, 8);
    assert_eq!(renderer.tab_width(), 8);
}

#[test]
fn dropped_directory_readme_lookup_is_case_insensitive() {
    let dir = TempDir::new("drop-dir");
    let readme = dir.path().join("rEaDmE.mD");
    std::fs::write(&readme, "# Hello\n").expect("write readme");
    let found = find_readme(dir.path()).expect("find readme");
    assert!(same_path(&found, &readme));
}

#[test]
fn ime_preedit_does_not_change_the_query_until_it_is_committed() {
    use qmdv_core::doc::Document;
    let doc = Document::parse("plain\n");
    let mut ui = search_ui_with(&doc, "");
    assert!(ui.set_preedit("にほん".to_owned()));
    assert_eq!(ui.query(), "");
    assert_eq!(ui.preedit, "にほん");
    // The commit path appends characters through `push` and clears preedit.
    for ch in "日本".chars() {
        ui.push(ch);
    }
    assert!(ui.set_preedit(String::new()));
    assert_eq!(ui.query(), "日本");
    ui.close();
    assert!(ui.preedit.is_empty());
}

#[test]
fn current_match_maps_to_its_projected_line() {
    use qmdv_core::doc::Document;
    let doc = Document::parse("one target two target\n");
    let mut ui = search_ui_with(&doc, "target");
    ui.step(true);
    let current = ui.current_highlight().expect("current match");
    assert_eq!(current.block, 0);
    assert_eq!(&current.line[current.range.clone()], "target");
    assert_eq!(current.range.start, "one target two ".len());
}

#[test]
fn zoom_anchor_keeps_the_center_fraction() {
    // 100px into a 1000px document, 200px viewport: center at 20%.
    assert!((zoom_anchor(100.0, 200.0, 1000.0, 200.0, 2000.0) - 300.0).abs() < 0.01);
    // The viewport may grow because the search bar scales with the zoom.
    assert!((zoom_anchor(100.0, 200.0, 1000.0, 250.0, 2000.0) - 275.0).abs() < 0.01);
    assert_eq!(zoom_anchor(0.0, 200.0, 0.0, 200.0, 0.0), 0.0);
}

// --- P2-2: chunked Markdown rendering ------------------------------

fn synthetic_markdown(target: usize) -> String {
    let mut source = String::with_capacity(target + 512);
    let mut index = 0usize;
    while source.len() < target {
        source.push_str(&format!(
            "# Section {index}\n\nparagraph alpha {index} {} more words here.\n\n\
             - item one\n- item two\n\n\
             | column a | column b |\n| --- | --- |\n| {index} | value |\n\n\
             ```rust\nfn f{index}() {{}}\n```\n\n",
            "lorem ipsum dolor sit amet consectetur ".repeat(4)
        ));
        index += 1;
    }
    source
}

fn test_fonts() -> Option<Fonts> {
    let mut fonts = Fonts::new();
    fonts.load_system_fonts();
    (!fonts.db().is_empty()).then_some(fonts)
}

#[test]
fn chunk_view_parses_only_the_visible_sections() {
    let source = synthetic_markdown(600 * 1024);
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    assert!(chunked.sections().len() > 8);
    let theme = Theme::light();
    let mut view = ChunkView::default();
    let total = view.total(&chunked, 1, 800.0, &theme, true);
    assert!(total > 800.0);

    assert!(view.ensure_composite(&chunked, 0.0, 800.0, 800.0, &theme, true));
    let composite = view.composite.as_ref().expect("composite");
    assert_eq!(composite.first, 0);
    assert!(
        composite.end < chunked.sections().len(),
        "only the first screens should be parsed"
    );
    assert!(!composite.doc.blocks.is_empty());
    assert!(
        composite
            .doc
            .blocks
            .iter()
            .all(|block| block.id < composite.doc.block_count)
    );
    assert!(view.parsed.len() < chunked.sections().len());

    // A small scroll keeps the same composite (no unnecessary reparse).
    assert!(!view.ensure_composite(&chunked, 10.0, 800.0, 800.0, &theme, true));

    // A jump near the end builds a later slice and shifts the origin.
    let total = view.total(&chunked, 1, 800.0, &theme, true);
    assert!(view.ensure_composite(
        &chunked,
        (total - 800.0).max(0.0),
        800.0,
        800.0,
        &theme,
        true
    ));
    let composite = view.composite.as_ref().expect("composite");
    assert!(composite.first > 0);
    assert!(composite.start_y > 0.0);
}

#[test]
fn cumulative_section_tops_are_cached_until_heights_change() {
    let source = synthetic_markdown(600 * 1024);
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let theme = Theme::light();
    let mut view = ChunkView::default();
    view.total(&chunked, 1, 800.0, &theme, true);

    let first = view.cumulative_tops_cached();
    let second = view.cumulative_tops_cached();
    assert!(
        Arc::ptr_eq(&first, &second),
        "unchanged heights reuse the cache"
    );

    // Parsing a section updates its measured height and invalidates the
    // cached offsets.
    view.parse_section(&chunked, 0, 800.0, &theme, true, (0, 1));
    let third = view.cumulative_tops_cached();
    assert!(!Arc::ptr_eq(&first, &third));
    assert_eq!(third.len(), view.heights.len());
}

#[test]
fn cumulative_section_tops_match_the_per_section_sum() {
    let source = synthetic_markdown(600 * 1024);
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let theme = Theme::light();
    let mut view = ChunkView::default();
    view.total(&chunked, 1, 800.0, &theme, true);
    assert!(view.heights.len() > 2);

    let tops = view.cumulative_tops();
    assert_eq!(tops.len(), view.heights.len());
    let mut expected = 0.0;
    for (index, top) in tops.iter().enumerate() {
        assert!((top - expected).abs() < 0.01, "section {index} top");
        assert!(
            (view.section_top(index) - expected).abs() < 0.01,
            "section_top({index}) must agree with the one-pass offsets"
        );
        expected += view.heights[index];
    }
    assert!((view.section_top(view.heights.len()) - expected).abs() < 0.01);

    // The precomputed array must produce the same heading position as the
    // convenience wrapper (which re-derives it).
    let index = chunked.headings().len() / 2;
    let with_offsets = view.heading_top_in(&chunked, index, 800.0, &theme, true, &tops);
    let with_wrapper = view.heading_top(&chunked, index, 800.0, &theme, true);
    match (with_offsets, with_wrapper) {
        (Some(a), Some(b)) => assert!((a - b).abs() < 0.01),
        (None, None) => {}
        other => panic!("heading top mismatch: {other:?}"),
    }
}

#[test]
fn chunked_first_screen_lays_out_visible_blocks() {
    let Some(mut fonts) = test_fonts() else {
        return;
    };
    let source = synthetic_markdown(600 * 1024);
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let theme = Theme::light();
    let mut view = ChunkView::default();
    view.total(&chunked, 1, 800.0, &theme, true);
    assert!(view.ensure_composite(&chunked, 0.0, 800.0, 800.0, &theme, true));
    let composite = view.composite.as_ref().expect("composite");
    let lines = qmdv_render::layout_lines(&mut fonts, &composite.doc, 0.0..800.0, 800.0, &theme);
    assert!(!lines.is_empty(), "the first screen must draw text");
    let text: String = lines
        .iter()
        .flat_map(|line| line.fragments.iter())
        .map(|fragment| fragment.text.as_str())
        .collect();
    assert!(
        text.contains("Section 0"),
        "missing first heading: {text:?}"
    );
    assert!(text.contains("paragraph alpha 0"));
}

#[test]
fn chunked_scrolling_across_sections_renders_later_headings() {
    let Some(mut fonts) = test_fonts() else {
        return;
    };
    let source = synthetic_markdown(600 * 1024);
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let theme = Theme::light();
    let mut view = ChunkView::default();
    view.total(&chunked, 1, 800.0, &theme, true);

    // Pick a heading well past the first screen.
    let target = chunked
        .headings()
        .iter()
        .position(|heading| heading.section >= 10)
        .expect("tenth section heading");
    let heading = chunked.headings()[target].clone();
    let top = view
        .prepare_heading(&chunked, target, 800.0, &theme, true)
        .expect("heading top");
    assert!(top > 800.0);

    // The app scrolls with a small top margin; the composite may then start
    // at the heading's own section.
    let scroll = (top - 24.0).max(0.0);
    assert!(view.ensure_composite(&chunked, scroll, 800.0, 800.0, &theme, true));
    let composite = view.composite.as_ref().expect("composite");
    assert!(composite.first > 0);
    assert!(composite.first <= heading.section && heading.section < composite.end);
    let local = scroll - composite.start_y;
    let lines = qmdv_render::layout_lines(
        &mut fonts,
        &composite.doc,
        local..(local + 800.0),
        800.0,
        &theme,
    );
    let text: String = lines
        .iter()
        .flat_map(|line| line.fragments.iter())
        .map(|fragment| fragment.text.as_str())
        .collect();
    assert!(
        text.contains(&heading.text),
        "heading {:?} was not laid out after scrolling: {text:?}",
        heading.text
    );
}

#[test]
fn chunked_search_index_shares_the_source_allocation() {
    let chunked = ChunkedMarkdown::build(Arc::from("alpha alpha\n"));
    let index = TextIndex::from_shared(chunked.shared_source());
    assert_eq!(index.text.as_ptr(), chunked.source().as_ptr());
    assert_eq!(index.text.len(), chunked.len());
}

#[cfg(windows)]
#[test]
fn normalize_path_key_unifies_verbatim_prefixes_and_case() {
    let canonical = normalize_path_key(Path::new(r"\\?\C:\a\B.md"));
    let event = normalize_path_key(Path::new(r"c:\A\b.md"));
    assert_eq!(canonical, event);

    assert_eq!(
        normalize_path_key(Path::new(r"\\?\UNC\server\Share\File.md")),
        normalize_path_key(Path::new(r"\\server\share\file.md"))
    );
    assert_eq!(
        normalize_path_key(Path::new("C:/a/B.md")),
        normalize_path_key(Path::new(r"c:\A\b.md"))
    );
}

#[test]
fn shortcut_index_uses_canonical_specs_and_skips_unbound_commands() {
    let mut settings = Settings::default();
    // Default zoom-in is Ctrl++ but the app accepts the "=" spelling too.
    let spec = KeySpec::parse("Ctrl+=").expect("spec");
    assert_eq!(
        build_shortcut_index(&settings).get(&spec.canonical()),
        Some(&"zoom_in".to_owned())
    );
    settings.shortcuts.insert("copy".to_owned(), String::new());
    settings
        .shortcuts
        .insert("new_tab".to_owned(), "NotARealKey".to_owned());
    let index = build_shortcut_index(&settings);
    assert!(!index.values().any(|id| id == "copy"));
    assert!(!index.values().any(|id| id == "new_tab"));
    assert_eq!(index.len(), Settings::default().shortcuts.len() - 2);
}

#[test]
fn appearance_changes_are_limited_to_visual_settings() {
    let base = Settings::default();
    let mut scroll = base.clone();
    scroll.scroll_lines = 8.0;
    assert!(!settings_appearance_differs(&base, &scroll));

    let mut size = base.clone();
    size.font_size = 20.0;
    assert!(settings_appearance_differs(&base, &size));

    let mut weight = base.clone();
    weight.font_weight = 600;
    assert!(settings_appearance_differs(&base, &weight));

    let mut theme = base.clone();
    theme.theme = ThemeMode::Dark;
    assert!(settings_appearance_differs(&base, &theme));

    let mut keys = base.clone();
    keys.shortcuts
        .insert("search".to_owned(), "Ctrl+G".to_owned());
    assert!(!settings_appearance_differs(&base, &keys));
}

#[test]
fn custom_colors_override_known_theme_keys_only() {
    let mut custom = qmdv_core::settings::CustomTheme::default();
    custom
        .colors
        .insert("background".to_owned(), "#101820".to_owned());
    custom
        .colors
        .insert("toolbar_icon".to_owned(), "#abcdef".to_owned());
    custom
        .colors
        .insert("not_a_theme_key".to_owned(), "#ff0000".to_owned());
    custom.colors.insert("text".to_owned(), "nope".to_owned());
    let mut theme = Theme::dark();
    let original_text = theme.text;
    apply_custom_colors(&mut theme, &custom);
    assert_eq!(theme.background, qmdv_render::Color::rgb(0x10, 0x18, 0x20));
    assert_eq!(
        theme.toolbar_text,
        qmdv_render::Color::rgb(0xab, 0xcd, 0xef)
    );
    assert_eq!(theme.text, original_text);
}

#[test]
fn build_theme_applies_font_size_weight_zoom_and_dpi() {
    let settings = Settings {
        theme: ThemeMode::Light,
        font_size: 20.0,
        font_weight: 600,
        ..Settings::default()
    };
    // Physical font size = font_size × zoom × window scale.
    let theme = build_theme(&settings, true, 1.5, 2.0);
    assert!(!theme.dark);
    assert_eq!(theme.font_weight, 600);
    assert!((theme.base_font_size - 60.0).abs() < 0.01);
    // Margins only follow the DPI; zoom must not move them.
    assert!((theme.margin - BODY_MARGIN * 2.0).abs() < 0.01);
    assert!((theme.block_gap - BODY_BLOCK_GAP * 2.0).abs() < 0.01);
    let zoomed = build_theme(&settings, true, 3.0, 2.0);
    assert!((zoomed.margin - theme.margin).abs() < 0.01);

    let custom = Settings {
        theme: ThemeMode::Custom,
        ..Settings::default()
    };
    assert!(
        build_theme(&custom, false, 1.0, 1.0).dark,
        "custom base is dark"
    );
}

#[test]
fn scale_override_accepts_only_supported_values() {
    assert_eq!(scale_with_override(1.25, None), 1.25);
    assert_eq!(scale_with_override(1.25, Some(2.0)), 2.0);
    // Out-of-range / invalid overrides fall back to the real DPI.
    assert_eq!(scale_with_override(1.25, Some(0.5)), 1.25);
    assert_eq!(scale_with_override(1.25, Some(8.0)), 1.25);
    assert_eq!(scale_with_override(1.25, Some(f32::NAN)), 1.25);
    assert_eq!(scale_with_override(f32::NAN, None), 1.0);
}

#[test]
fn ui_size_is_physical_pixels() {
    assert_eq!(ui_size(1500, 900), (1500.0, 900.0));
    assert_eq!(ui_size(1, 1), (1.0, 1.0));
}

#[test]
fn wheel_deltas_are_converted_to_physical_pixels() {
    // A wheel notch is `scroll_lines` physical lines.
    let line = 24.0;
    let notch = wheel_scroll_delta(MouseScrollDelta::LineDelta(0.0, 1.0), line, 3.0);
    assert_eq!(notch, -72.0);
    // Pixel deltas are already physical: no scale division.
    let pixels = wheel_scroll_delta(
        MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 120.0)),
        line,
        3.0,
    );
    assert_eq!(pixels, -120.0);
    // The settings panel uses the same helper with one line per notch.
    let panel = wheel_scroll_delta(MouseScrollDelta::LineDelta(0.0, 1.0), line, 1.0);
    assert_eq!(panel, -24.0);
}

#[test]
fn horizontal_only_wheel_events_have_no_vertical_amount() {
    assert_eq!(
        wheel_vertical_amount(MouseScrollDelta::LineDelta(2.0, 0.0)),
        0.0
    );
    assert_eq!(
        wheel_vertical_amount(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
            40.0, 0.0
        ))),
        0.0
    );
    assert!(wheel_vertical_amount(MouseScrollDelta::LineDelta(0.0, 1.0)).abs() > 0.5);
    // Guard: no redraw / mark_scrolled is triggered below this threshold.
    assert!(
        wheel_vertical_amount(MouseScrollDelta::LineDelta(9.0, 0.0)).abs() < WHEEL_DELTA_EPSILON
    );
}

#[test]
fn horizontal_wheel_deltas_are_positive_right_and_state_aware() {
    assert_eq!(
        wheel_horizontal_amount(MouseScrollDelta::LineDelta(2.0, 0.0)),
        2.0
    );
    assert_eq!(
        wheel_horizontal_amount(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
            40.0, 0.0
        ))),
        40.0
    );
    // winit inverts the horizontal axes: a physical "wheel right" arrives
    // as `LineDelta(-1.0, 0.0)`, and trackpad pixel deltas are inverted too.
    assert_eq!(
        wheel_horizontal_delta(MouseScrollDelta::LineDelta(-1.0, 0.0), 24.0, 3.0),
        72.0
    );
    assert_eq!(
        wheel_horizontal_delta(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(-40.0, 0.0)),
            24.0,
            3.0
        ),
        40.0
    );
    // Shift+scroll down produces a positive vertical dy (content moves
    // down), which the horizontal fallback applies to `scroll_x` so the
    // content moves right. The `WM_MOUSEHWHEEL` right gesture arrives as
    // `LineDelta(-1.0, 0.0)` on Windows and must also produce a positive
    // horizontal delta.
    let dy = wheel_scroll_delta(MouseScrollDelta::LineDelta(0.0, -1.0), 24.0, 3.0);
    assert_eq!(dy, 72.0);
    assert!(dy > 0.0, "scroll down is positive dy: {dy}");
    let hwheel = wheel_horizontal_delta(MouseScrollDelta::LineDelta(-1.0, 0.0), 24.0, 3.0);
    assert!(hwheel > 0.0, "horizontal wheel right moves right: {hwheel}");
    // A pure vertical wheel produces no horizontal delta.
    assert_eq!(
        wheel_horizontal_amount(MouseScrollDelta::LineDelta(0.0, 1.0)),
        0.0
    );
    // Horizontal bars only exist when content overflows.
    let renderer = Renderer::new();
    let rect = Rect::new(0.0, 0.0, 300.0, 200.0);
    for kind in [TabKind::Code, TabKind::Markdown, TabKind::Image] {
        assert!(horizontal_scrollbars_for(kind, &renderer, rect, 8.0).is_empty());
    }
    assert!(horizontal_scrollbars_for(TabKind::Code, &renderer, rect, 0.0).is_empty());
}

#[test]
fn outline_cache_reuses_heading_handles_until_the_document_changes() {
    let rows: Arc<[OutlineRow]> = vec![
        OutlineRow {
            text: Arc::from("A"),
            depth: 0,
            active: false,
        },
        OutlineRow {
            text: Arc::from("B"),
            depth: 1,
            active: false,
        },
    ]
    .into();
    let cache = OutlineCache {
        tab: 7,
        content_hash: 99,
        chunked: false,
        rows,
    };
    assert!(cache.matches(7, 99, false));
    assert!(!cache.matches(8, 99, false));
    assert!(!cache.matches(7, 100, false));
    assert!(!cache.matches(7, 99, true));
    // Cloning cached rows only bumps the Arc handles (no string copy).
    let cloned = cache.rows.to_vec();
    assert!(Arc::ptr_eq(&cache.rows[0].text, &cloned[0].text));
    assert_eq!(cloned[0].text.as_ref(), "A");
}

#[test]
fn tab_items_cache_reuses_title_handles_until_metadata_changes() {
    let mut tabs = TabSet::new();
    let id = tabs.open_text(None, "# title\n");
    let mut cache = TabItemsCache::default();

    cache.refresh(&tabs);
    let first = Arc::clone(&cache.rows[0].1);
    cache.refresh(&tabs);
    assert!(
        Arc::ptr_eq(&first, &cache.rows[0].1),
        "an unchanged tab must keep its cached title"
    );

    tabs.set_title(id, "renamed");
    cache.refresh(&tabs);
    assert!(!Arc::ptr_eq(&first, &cache.rows[0].1));
    assert_eq!(cache.rows[0].1.as_ref(), "renamed");
}

#[test]
fn tab_toggle_is_unified_for_open_and_closed_sidebars() {
    let closed_inset = tab_toggle_inset(true, false, 2.0);
    let open_inset = tab_toggle_inset(true, true, 2.0);
    assert!(closed_inset > 0.0);
    assert_eq!(closed_inset, open_inset);
    assert_eq!(tab_toggle_inset(false, false, 2.0), 0.0);
    assert_eq!(tab_toggle_inset(false, true, 2.0), 0.0);

    let closed_rect = tab_toggle_rect_for(closed_inset, 50.0, 34.0).expect("closed toggle");
    let open_rect = tab_toggle_rect_for(open_inset, 50.0, 34.0).expect("open toggle");
    assert_eq!(closed_rect, open_rect);
    assert_eq!(closed_rect.x, 0.0);
    assert_eq!(closed_rect.y, 50.0);

    // Open shows the close icon, closed shows the open icon.
    assert_eq!(tab_toggle_icon(true), Icon::PanelLeftClose);
    assert_eq!(tab_toggle_icon(false), Icon::PanelLeftOpen);

    // Clicking the square toggles; outside it does nothing.
    let center_x = closed_rect.x + closed_rect.width * 0.5;
    let center_y = closed_rect.y + closed_rect.height * 0.5;
    assert!(tab_toggle_click_hits(Some(closed_rect), center_x, center_y));
    assert!(!tab_toggle_click_hits(
        Some(closed_rect),
        closed_rect.x + closed_rect.width + 1.0,
        center_y
    ));
    assert!(!tab_toggle_click_hits(None, center_x, center_y));
    assert!(toggled_sidebar_state(false));
    assert!(!toggled_sidebar_state(true));
}

#[test]
fn recent_start_does_not_need_a_welcome_tab() {
    assert!(welcome_tab_needed(true, false));
    assert!(!welcome_tab_needed(true, true));
    assert!(!welcome_tab_needed(false, false));
    assert!(!welcome_tab_needed(false, true));
}

#[test]
fn close_all_returns_to_the_configured_start_view() {
    assert_eq!(
        close_all_target(StartupMode::Recent),
        CloseAllTarget::Recent
    );
    assert_eq!(
        close_all_target(StartupMode::Empty),
        CloseAllTarget::Welcome
    );
}

#[test]
fn recent_view_keys_scroll_the_recent_list() {
    assert_eq!(
        recent_key_action(PhysicalKey::Code(KeyCode::ArrowDown), 20.0, 400.0),
        Some(RecentScrollAction::By(20.0))
    );
    assert_eq!(
        recent_key_action(PhysicalKey::Code(KeyCode::ArrowUp), 20.0, 400.0),
        Some(RecentScrollAction::By(-20.0))
    );
    assert_eq!(
        recent_key_action(PhysicalKey::Code(KeyCode::PageDown), 20.0, 400.0),
        Some(RecentScrollAction::By(400.0))
    );
    assert_eq!(
        recent_key_action(PhysicalKey::Code(KeyCode::Home), 20.0, 400.0),
        Some(RecentScrollAction::Home)
    );
    assert_eq!(
        recent_key_action(PhysicalKey::Code(KeyCode::End), 20.0, 400.0),
        Some(RecentScrollAction::End)
    );
    // A letter key is not a recent-list scroll action.
    assert_eq!(
        recent_key_action(PhysicalKey::Code(KeyCode::KeyJ), 20.0, 400.0),
        None
    );
}

#[test]
fn recent_view_blocks_document_commands_only() {
    for command in [
        "search",
        "find_next",
        "find_prev",
        "copy",
        "select_all",
        "next_tab",
        "prev_tab",
        "toggle_sidebar",
        "toggle_outline",
        "toggle_wrap",
    ] {
        assert!(shortcut_blocked_by_recent(command), "{command}");
    }
    for command in ["open_file", "open_folder", "new_window", "settings"] {
        assert!(!shortcut_blocked_by_recent(command), "{command}");
    }
}

#[test]
fn chapter_badge_waits_until_the_heading_is_above_the_viewport() {
    // Heading occupies 0..30; while any part is visible no pill.
    assert!(!chapter_above_viewport(Some(0.0), 30.0, 0.0));
    assert!(!chapter_above_viewport(Some(0.0), 30.0, 29.0));
    assert!(chapter_above_viewport(Some(0.0), 30.0, 30.0));
    assert!(chapter_above_viewport(Some(100.0), 20.0, 500.0));
    // Unknown / non-finite headings never show a pill.
    assert!(!chapter_above_viewport(None, 30.0, 500.0));
    assert!(!chapter_above_viewport(Some(f32::NAN), 30.0, 500.0));
}

#[test]
fn scroll_motion_duration_is_scale_independent() {
    // The same logical distance takes the same time at 100% and 200% DPI.
    let at_1x = scroll_motion_duration_for(1000.0, 1.0);
    let at_2x = scroll_motion_duration_for(2000.0, 2.0);
    assert_eq!(at_1x, at_2x);
    // A tiny logical distance stays at the minimum, a huge one at the cap.
    assert_eq!(
        scroll_motion_duration_for(1.0, 2.0),
        SCROLL_MOTION_MIN_DURATION
    );
    assert_eq!(
        scroll_motion_duration_for(1_000_000.0, 1.0),
        SCROLL_MOTION_MAX_DURATION
    );
}

#[test]
fn stale_background_results_are_rejected_by_generation() {
    assert!(generation_is_current(7, 7));
    assert!(!generation_is_current(7, 6));
}

#[test]
fn dpi_change_preserves_physical_scroll_and_drawer_size() {
    assert!((dpi_ratio(2.0, 1.0) - 2.0).abs() < 1e-6);
    assert!((dpi_ratio(1.5, 1.25) - 1.2).abs() < 1e-6);
    assert_eq!(dpi_ratio(2.0, 0.0), 1.0);
    assert_eq!(dpi_ratio(f32::NAN, 1.0), 1.0);
    // A scroll position measured in physical pixels follows the ratio.
    let scroll = 400.0;
    let rescaled = scroll * dpi_ratio(1.5, 1.0);
    assert!((rescaled - 600.0).abs() < 0.01);
    // Drawer limits are physical and clamp the rescaled width.
    let (min, max) = sidebar_limits_for(1200.0, 1.5);
    assert!((min - SIDEBAR_MIN_WIDTH * 1.5).abs() < 0.01);
    assert!((max - 720.0).abs() < 0.01);
    assert_eq!(220.0_f32.clamp(min, max), min);
    assert_eq!(
        (SIDEBAR_DEFAULT_WIDTH * 1.5).clamp(min, max),
        SIDEBAR_DEFAULT_WIDTH * 1.5
    );
}

#[test]
fn key_names_cover_named_and_physical_fallbacks() {
    assert_eq!(named_key_name(NamedKey::F3), Some("f3"));
    assert_eq!(named_key_name(NamedKey::PageDown), Some("pagedown"));
    assert_eq!(named_key_name(NamedKey::ArrowLeft), Some("left"));
    assert_eq!(named_key_name(NamedKey::Control), None);
    assert_eq!(
        physical_key_name(PhysicalKey::Code(KeyCode::KeyO)),
        Some("o".to_owned())
    );
    assert_eq!(
        physical_key_name(PhysicalKey::Code(KeyCode::Comma)),
        Some(",".to_owned())
    );
}

#[test]
fn eased_scroll_hits_endpoints_and_is_monotonic() {
    let duration = scroll_motion_duration(100.0);
    assert!((eased_scroll(10.0, 30.0, Duration::ZERO, duration) - 10.0).abs() < 1e-4);
    assert!((eased_scroll(10.0, 30.0, duration, duration) - 30.0).abs() < 1e-4);
    // Elapsed time past the duration stays clipped to the target.
    assert!((eased_scroll(10.0, 30.0, duration * 2, duration) - 30.0).abs() < 1e-4);

    let mut last = f32::NEG_INFINITY;
    for step in 0..=20u32 {
        let elapsed = duration * step / 20;
        let value = eased_scroll(-5.0, 55.0, elapsed, duration);
        assert!((-5.0..=55.0).contains(&value), "step {step}: {value}");
        assert!(value >= last - 1e-4, "not monotonic at step {step}");
        last = value;
    }

    // Ease-out cubic: most of the distance is covered early.
    let mid = eased_scroll(0.0, 100.0, duration / 2, duration);
    assert!(mid > 50.0, "midpoint {mid} should be past half");

    // Degenerate inputs snap to the target.
    assert_eq!(
        eased_scroll(0.0, 100.0, Duration::ZERO, Duration::ZERO),
        100.0
    );
    assert_eq!(eased_scroll(f32::NAN, 5.0, Duration::ZERO, duration), 5.0);
    assert!(eased_scroll(5.0, f32::NAN, Duration::ZERO, duration).is_nan());
}

#[test]
fn scroll_motion_duration_scales_with_distance_and_clamps() {
    assert_eq!(scroll_motion_duration(0.0), SCROLL_MOTION_MIN_DURATION);
    assert_eq!(scroll_motion_duration(50.0), SCROLL_MOTION_MIN_DURATION);
    let mid = scroll_motion_duration(1000.0);
    assert!(mid > SCROLL_MOTION_MIN_DURATION && mid < SCROLL_MOTION_MAX_DURATION);
    assert_eq!(
        scroll_motion_duration(100_000.0),
        SCROLL_MOTION_MAX_DURATION
    );
    assert_eq!(scroll_motion_duration(f32::NAN), SCROLL_MOTION_MIN_DURATION);
}

#[test]
fn autoscroll_velocity_has_a_dead_zone_and_clamps() {
    // Inside ±8 px nothing moves, including the exact edges.
    assert_eq!(autoscroll_velocity(0.0, 1.0, 1.0), 0.0);
    assert_eq!(autoscroll_velocity(8.0, 1.0, 1.0), 0.0);
    assert_eq!(autoscroll_velocity(-8.0, 1.0, 1.0), 0.0);
    assert_eq!(autoscroll_velocity(4.0, 1.0, 1.0), 0.0);
    // Outside the dead zone the speed is proportional (6 px/s per px at 1x).
    assert!((autoscroll_velocity(20.0, 1.0, 1.0) - 120.0).abs() < 1e-4);
    assert!((autoscroll_velocity(-20.0, 1.0, 1.0) + 120.0).abs() < 1e-4);
    assert!(autoscroll_velocity(80.0, 1.0, 1.0) > autoscroll_velocity(20.0, 1.0, 1.0));
    // The magnitude is capped at 1500 px/s in both directions.
    assert_eq!(autoscroll_velocity(300.0, 1.0, 1.0), AUTOSCROLL_MAX_SPEED);
    assert_eq!(autoscroll_velocity(-300.0, 1.0, 1.0), -AUTOSCROLL_MAX_SPEED);
    assert_eq!(autoscroll_velocity(1.0e9, 1.0, 1.0), AUTOSCROLL_MAX_SPEED);
    // Non-finite offsets are treated as no motion.
    assert_eq!(autoscroll_velocity(f32::NAN, 1.0, 1.0), 0.0);
    assert_eq!(autoscroll_velocity(f32::INFINITY, 1.0, 1.0), 0.0);
    assert_eq!(autoscroll_velocity(f32::NEG_INFINITY, 1.0, 1.0), 0.0);
}

#[test]
fn autoscroll_speed_multiplies_gain_and_cap() {
    // The default setting (2×) makes the same pointer offset twice as fast.
    assert!((autoscroll_velocity(20.0, 1.0, 2.0) - 240.0).abs() < 1e-4);
    assert_eq!(
        autoscroll_velocity(1.0e9, 1.0, 2.0),
        AUTOSCROLL_MAX_SPEED * 2.0
    );
    // Invalid speed falls back to 1× and extreme values clamp to the range.
    assert_eq!(
        autoscroll_velocity(1.0e9, 1.0, f32::NAN),
        AUTOSCROLL_MAX_SPEED
    );
    assert_eq!(
        autoscroll_velocity(1.0e9, 1.0, 100.0),
        AUTOSCROLL_MAX_SPEED * AUTOSCROLL_SPEED_MAX
    );
}

#[test]
fn autoscroll_metrics_follow_the_dpi_scale() {
    // The dead zone and the speed cap are physical pixels: at 2× they both
    // double while the gain stays in physical px/s per px.
    assert_eq!(autoscroll_velocity(8.0, 2.0, 1.0), 0.0);
    assert_eq!(autoscroll_velocity(16.0, 2.0, 1.0), 0.0);
    assert!(autoscroll_velocity(17.0, 2.0, 1.0) > 0.0);
    assert_eq!(
        autoscroll_velocity(1000.0, 2.0, 1.0),
        AUTOSCROLL_MAX_SPEED * 2.0
    );
    assert_eq!(
        autoscroll_velocity(1.0e9, 2.0, 1.0),
        AUTOSCROLL_MAX_SPEED * 2.0
    );
    // Invalid scales fall back to 1×; zero is treated as the 0.1 floor.
    assert_eq!(
        autoscroll_velocity(300.0, f32::NAN, 1.0),
        AUTOSCROLL_MAX_SPEED
    );
    assert_eq!(
        autoscroll_velocity(300.0, 0.0, 1.0),
        AUTOSCROLL_MAX_SPEED * 0.1
    );
}

#[test]
fn autoscroll_step_reports_movement_only_inside_the_document() {
    // Normal movement: the offset changes and a redraw is warranted.
    let (next, moved) = autoscroll_step(100.0, 500.0, 600.0, 0.016);
    assert!(moved);
    assert!((next - 109.6).abs() < 0.01);

    // Pinned to the bottom: non-zero velocity, no movement, no redraw.
    let (next, moved) = autoscroll_step(500.0, 500.0, 600.0, 0.016);
    assert_eq!(next, 500.0);
    assert!(!moved);

    // Pinned to the top while scrolling up.
    let (next, moved) = autoscroll_step(0.0, 500.0, -600.0, 0.016);
    assert_eq!(next, 0.0);
    assert!(!moved);

    // A tiny sub-pixel movement is treated as no movement.
    let (_, moved) = autoscroll_step(100.0, 500.0, 0.001, 0.001);
    assert!(!moved);

    // Degenerate input never moves.
    assert!(!autoscroll_step(f32::NAN, 500.0, 600.0, 0.016).1);
    assert!(!autoscroll_step(100.0, f32::NAN, 600.0, 0.016).1);
    assert!(!autoscroll_step(100.0, 500.0, f32::NAN, 0.016).1);
}

#[test]
fn middle_release_stops_only_for_a_long_press_or_movement() {
    // Short click without movement: keep the toggle session.
    assert!(!autoscroll_release_stops(Duration::from_millis(0), false));
    assert!(!autoscroll_release_stops(Duration::from_millis(249), false));
    // Long press (>= 250ms) stops.
    assert!(autoscroll_release_stops(Duration::from_millis(250), false));
    // Any movement stops regardless of duration.
    assert!(autoscroll_release_stops(Duration::from_millis(10), true));
}

#[test]
fn cursor_priority_prefers_the_splitter() {
    assert_eq!(
        cursor_for_hover(true, true),
        CursorIcon::EwResize,
        "splitter resize wins over a clickable target"
    );
    assert_eq!(cursor_for_hover(false, true), CursorIcon::Pointer);
    assert_eq!(cursor_for_hover(false, false), CursorIcon::Default);
}

#[test]
fn ctrl_digits_select_tabs_but_shifted_digits_do_not() {
    let ctrl = ModifiersState::CONTROL;
    for (code, index) in [
        (KeyCode::Digit1, 0),
        (KeyCode::Digit5, 4),
        (KeyCode::Digit9, 8),
    ] {
        assert_eq!(tab_select_index(PhysicalKey::Code(code), ctrl), Some(index));
    }
    // Cmd (Super) is the macOS command modifier.
    assert_eq!(
        tab_select_index(PhysicalKey::Code(KeyCode::Digit2), ModifiersState::SUPER),
        Some(1)
    );
    // Plain digits, Shift+digit (e.g. `!`), and Alt+digit never select.
    assert_eq!(
        tab_select_index(PhysicalKey::Code(KeyCode::Digit1), ModifiersState::empty()),
        None
    );
    assert_eq!(
        tab_select_index(
            PhysicalKey::Code(KeyCode::Digit1),
            ModifiersState::CONTROL | ModifiersState::SHIFT
        ),
        None
    );
    assert_eq!(
        tab_select_index(
            PhysicalKey::Code(KeyCode::Digit1),
            ModifiersState::CONTROL | ModifiersState::ALT
        ),
        None
    );
    // Non-digit keys are not tab selections.
    assert_eq!(
        tab_select_index(PhysicalKey::Code(KeyCode::KeyA), ctrl),
        None
    );
}

#[test]
fn search_bar_keeps_digits_and_symbols_as_text() {
    // `1`..`9` are plain text in the search bar: never a tab switch.
    for code in [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ] {
        assert_eq!(
            search_key_action(Some(code), false, false, false, true),
            SearchKeyAction::InsertText
        );
    }
    // Shifted symbols (`!@#$%^&*(`) are text too.
    for code in [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ] {
        assert_eq!(
            search_key_action(Some(code), true, false, false, true),
            SearchKeyAction::InsertText
        );
    }

    // Editing/navigation keys stay dedicated.
    assert_eq!(
        search_key_action(Some(KeyCode::Escape), false, false, false, false),
        SearchKeyAction::Close
    );
    assert_eq!(
        search_key_action(Some(KeyCode::Enter), false, false, false, false),
        SearchKeyAction::Step { forward: true }
    );
    assert_eq!(
        search_key_action(Some(KeyCode::Enter), true, false, false, false),
        SearchKeyAction::Step { forward: false }
    );
    assert_eq!(
        search_key_action(Some(KeyCode::Backspace), false, false, false, false),
        SearchKeyAction::Backspace
    );

    // Command shortcuts (Ctrl+F, Ctrl+C, ...) pass through to the table.
    assert_eq!(
        search_key_action(Some(KeyCode::KeyF), false, true, false, true),
        SearchKeyAction::Pass
    );
    // While composing, keys belong to the IME: no text, no shortcut.
    assert_eq!(
        search_key_action(Some(KeyCode::Digit1), false, false, true, true),
        SearchKeyAction::Pass
    );
    // Backspace does not delete query text mid-composition.
    assert_eq!(
        search_key_action(Some(KeyCode::Backspace), false, false, true, false),
        SearchKeyAction::Pass
    );
    // Keys without text are not inserted.
    assert_eq!(
        search_key_action(Some(KeyCode::ArrowDown), false, false, false, false),
        SearchKeyAction::Pass
    );

    // End to end: the routed characters really land in the query while the
    // digit keys stay unusable as tab selection.
    use qmdv_core::doc::Document;
    let doc = Document::parse("plain\n");
    let mut ui = search_ui_with(&doc, "");
    for ch in "123456789!@#$%^&*(".chars() {
        ui.push(ch);
    }
    assert_eq!(ui.query(), "123456789!@#$%^&*(");
    assert_eq!(
        tab_select_index(PhysicalKey::Code(KeyCode::Digit1), ModifiersState::empty()),
        None
    );
}

#[test]
fn plain_shortcuts_are_suspended_while_typing_or_composing() {
    // Ctrl/Cmd shortcuts always work.
    assert!(shortcut_allowed(false, true, false, false));
    assert!(shortcut_allowed(false, true, true, false));
    // Plain single keys only fire outside the search bar.
    assert!(shortcut_allowed(false, false, false, false));
    assert!(!shortcut_allowed(false, false, true, false));
    // IME composition blocks everything, including Ctrl shortcuts.
    assert!(!shortcut_allowed(false, false, false, true));
    assert!(!shortcut_allowed(false, true, false, true));
    // Auto-repeat never fires a command, even with Ctrl.
    assert!(!shortcut_allowed(true, true, false, false));
    assert!(!shortcut_allowed(true, false, false, false));
}

#[test]
fn shifted_symbols_normalize_to_their_physical_key() {
    assert_eq!(unshift_symbol('<'), Some(","));
    assert_eq!(unshift_symbol('>'), Some("."));
    assert_eq!(unshift_symbol('!'), Some("1"));
    assert_eq!(unshift_symbol(')'), Some("0"));
    assert_eq!(unshift_symbol('?'), Some("/"));
    assert_eq!(unshift_symbol(':'), Some(";"));
    assert_eq!(unshift_symbol('"'), Some("'"));
    // `+` / `_` stay literal: their Shift is implied by the symbol itself.
    assert_eq!(unshift_symbol('+'), None);
    assert_eq!(unshift_symbol('_'), None);
    assert_eq!(unshift_symbol('a'), None);

    // A `Ctrl+Shift+,` binding matches the normalized event key.
    let spec = KeySpec::parse("Ctrl+Shift+,").expect("spec");
    assert!(spec.matches(
        ",",
        qmdv_core::settings::KeyModifiers::new(true, true, false, false)
    ));
}

#[test]
fn numpad_keys_fall_back_to_their_symbols() {
    assert_eq!(
        physical_key_name(PhysicalKey::Code(KeyCode::NumpadAdd)),
        Some("+".to_owned())
    );
    assert_eq!(
        physical_key_name(PhysicalKey::Code(KeyCode::NumpadSubtract)),
        Some("-".to_owned())
    );
    assert_eq!(
        physical_key_name(PhysicalKey::Code(KeyCode::Numpad0)),
        Some("0".to_owned())
    );
    assert_eq!(
        physical_key_name(PhysicalKey::Code(KeyCode::Numpad9)),
        Some("9".to_owned())
    );
    // The zoom-in default matches the keypad `+`.
    let zoom_in = KeySpec::parse("Ctrl++").expect("zoom");
    let key = physical_key_name(PhysicalKey::Code(KeyCode::NumpadAdd)).expect("numpad");
    assert!(zoom_in.matches(
        &key,
        qmdv_core::settings::KeyModifiers::new(true, true, false, false)
    ));
}

#[test]
fn cmd_and_ctrl_shortcuts_share_the_defaults() {
    let index = build_shortcut_index(&Settings::default());
    // A macOS Cmd+O event (Super) finds the Ctrl+O default.
    let cmd_o = KeySpec::parse("Super+O").expect("cmd");
    let candidates = shortcut_canonical_candidates(&cmd_o);
    assert!(candidates.contains(&"super+o".to_owned()));
    assert!(candidates.contains(&"ctrl+o".to_owned()));
    let command = candidates.iter().find_map(|key| index.get(key)).cloned();
    assert_eq!(command.as_deref(), Some("open_file"));

    // The reverse direction works for a Super binding.
    let ctrl_o = KeySpec::parse("Ctrl+O").expect("ctrl");
    assert!(shortcut_canonical_candidates(&ctrl_o).contains(&"super+o".to_owned()));

    // Without Ctrl/Super there is nothing to alias.
    let plain = KeySpec::parse("F3").expect("f3");
    assert_eq!(shortcut_canonical_candidates(&plain), vec!["f3"]);
}

#[test]
fn dpi_change_rescales_every_tab_scroll() {
    let mut tabs = TabSet::new();
    let first = tabs.open_text(None, "first\n");
    let second = tabs.open_text(None, "second\n");
    tabs.tab_mut(first).unwrap().scroll_y = 100.0;
    tabs.tab_mut(second).unwrap().scroll_y = 250.0;

    rescale_tab_scrolls(&mut tabs, 2.0);
    assert_eq!(tabs.tab(first).unwrap().scroll_y, 200.0);
    assert_eq!(tabs.tab(second).unwrap().scroll_y, 500.0);

    // Invalid ratios are ignored (no NaNs, no zeroing).
    rescale_tab_scrolls(&mut tabs, f32::NAN);
    rescale_tab_scrolls(&mut tabs, 0.0);
    assert_eq!(tabs.tab(first).unwrap().scroll_y, 200.0);
    assert_eq!(tabs.tab(second).unwrap().scroll_y, 500.0);
}

#[test]
fn narrow_windows_keep_the_sidebar_inside_the_window() {
    // 200px window: the drawer leaves room for the body and never exceeds
    // the window width, so `content_rect` cannot get a negative width.
    let (min, max) = sidebar_limits_for(200.0, 1.0);
    assert!(min <= max);
    assert!(max <= 200.0 - BODY_MIN_WIDTH + 0.01);
    assert!(200.0_f32.clamp(min, max) <= 200.0);
    assert!(200.0 - 200.0_f32.clamp(min, max) - SPLITTER_WIDTH >= 0.0);

    // A 0px / non-finite window collapses to zero instead of going negative.
    assert_eq!(sidebar_limits_for(0.0, 1.0), (0.0, 0.0));
    assert_eq!(sidebar_limits_for(f32::NAN, 1.0), (0.0, 0.0));

    // Normal windows keep the 60% cap and the 150px minimum.
    let (min, max) = sidebar_limits_for(1000.0, 1.0);
    assert!((min - SIDEBAR_MIN_WIDTH).abs() < 0.01);
    assert!((max - 600.0).abs() < 0.01);

    // On 2× DPI the body minimum scales too.
    let (_, max) = sidebar_limits_for(800.0, 2.0);
    assert!(max <= 800.0 - BODY_MIN_WIDTH * 2.0 + 0.01);
}

#[test]
fn every_mouse_button_ends_autoscroll() {
    assert!(autoscroll_stops_on_button(MouseButton::Left));
    assert!(autoscroll_stops_on_button(MouseButton::Right));
    assert!(autoscroll_stops_on_button(MouseButton::Middle));
    // Other buttons (back/forward, extra) do not.
    assert!(!autoscroll_stops_on_button(MouseButton::Back));
    assert!(!autoscroll_stops_on_button(MouseButton::Forward));
    assert!(!autoscroll_stops_on_button(MouseButton::Other(7)));
}

#[test]
fn find_readme_ignores_a_directory_named_readme_md() {
    let temp = TempDir::new("readme-dir");
    let directory = temp.path().join("readme.md");
    std::fs::create_dir_all(&directory).expect("create readme dir");
    assert_eq!(
        find_readme(temp.path()),
        None,
        "a directory must not be opened as Markdown"
    );

    // A real file (any casing) is still found.
    let files = TempDir::new("readme-file");
    let file = files.path().join("README.MD");
    std::fs::write(&file, "# real readme\n").expect("write readme");
    assert_eq!(find_readme(files.path()), Some(file));
}

#[test]
fn settings_notices_cover_load_failures_and_conflicts() {
    assert_eq!(settings_notices(None, &[]), None);
    assert_eq!(
        settings_load_notice("設定 JSON が不正です"),
        "設定の読み込みに失敗したため既定値を適用しました: 設定 JSON が不正です"
    );

    let conflicts = vec![(
        "Ctrl+Q".to_owned(),
        vec!["close_tab".to_owned(), "new_tab".to_owned()],
    )];
    let notice = shortcut_conflict_notice(&conflicts).expect("conflict notice");
    assert!(notice.starts_with("ショートカットが重複しています"));
    assert!(notice.contains("Ctrl+Q"));
    assert!(notice.contains("タブを閉じる"));
    assert!(notice.contains("新規タブ"));
    assert_eq!(shortcut_conflict_notice(&[]), None);

    let combined = settings_notices(Some("load failed"), &conflicts).expect("combined");
    assert!(combined.contains("load failed"));
    assert!(combined.contains("Ctrl+Q"));
    // The combined line is a single footer message.
    assert!(!combined.contains('\n'));
}

#[test]
fn copy_is_disabled_for_empty_or_collapsed_selections() {
    use qmdv_render::TextPos;
    let origin = TextPos {
        line: 0,
        frag: 0,
        byte: 0,
    };
    let collapsed = Selection::new(origin, origin);
    let dragged = Selection {
        focus: TextPos {
            line: 0,
            frag: 0,
            byte: 3,
        },
        ..Selection::new(origin, origin)
    };
    // A plain click selects nothing.
    assert!(!copy_is_available(Some(collapsed), Some("abc")));
    // A drag over whitespace extracts an empty string.
    assert!(!copy_is_available(Some(dragged), Some("")));
    assert!(!copy_is_available(Some(dragged), None));
    assert!(!copy_is_available(None, Some("abc")));
    assert!(copy_is_available(Some(dragged), Some("abc")));
}

#[test]
fn settings_file_name_matching_ignores_case() {
    assert!(is_settings_file_name(std::ffi::OsStr::new("settings.json")));
    assert!(is_settings_file_name(std::ffi::OsStr::new("SETTINGS.JSON")));
    assert!(is_settings_file_name(std::ffi::OsStr::new("Settings.Json")));
    assert!(!is_settings_file_name(std::ffi::OsStr::new(
        "settings.json.tmp"
    )));
    assert!(!is_settings_file_name(std::ffi::OsStr::new("readme.md")));
    assert!(!is_settings_file_name(std::ffi::OsStr::new("readme.txt")));
}

#[test]
fn recent_hit_mapping_opens_group_directories_and_original_entries() {
    let entries = vec![
        RecentEntry {
            path: PathBuf::from("C:/docs/a.md"),
            is_dir: false,
        },
        RecentEntry {
            path: PathBuf::from("C:/docs/sub"),
            is_dir: true,
        },
    ];
    let group = recent_hit_entry(
        Some(RecentHit::Group {
            directory: PathBuf::from("C:/docs"),
            first_index: 0,
        }),
        &entries,
    )
    .expect("group directory");
    assert!(group.is_dir);
    assert_eq!(group.path, PathBuf::from("C:/docs"));

    let entry =
        recent_hit_entry(Some(RecentHit::Entry { index: 1 }), &entries).expect("original entry");
    assert!(entry.is_dir);
    assert_eq!(entry.path, PathBuf::from("C:/docs/sub"));
    assert_eq!(
        recent_hit_entry(Some(RecentHit::Entry { index: 9 }), &entries),
        None
    );
    assert_eq!(recent_hit_entry(None, &entries), None);
}

#[test]
fn wrap_toggle_uses_the_active_code_tab_then_the_saved_setting() {
    // Active code tab wins, so Alt+Z flips the visible tab.
    assert!(toggled_wrap_setting(Some(false), true));
    assert!(!toggled_wrap_setting(Some(true), false));
    // Without a code tab the persisted setting itself flips.
    assert!(toggled_wrap_setting(None, false));
    assert!(!toggled_wrap_setting(None, true));
}

#[test]
fn hscroll_interaction_is_cleared_on_surface_changes() {
    let mut drag = Some(HScrollDrag {
        target: HScrollTarget::Region(7),
        grab_offset: 12.0,
    });
    let mut hover = Some(HScrollTarget::Code);
    clear_hscroll_interaction(&mut drag, &mut hover);
    assert_eq!(drag, None, "drag must not leak into another tab/overlay");
    assert_eq!(hover, None, "hover must be cleared with the old surface");
    // Idempotent when already cleared.
    clear_hscroll_interaction(&mut drag, &mut hover);
    assert_eq!(drag, None);
    assert_eq!(hover, None);
}

#[test]
fn zoom_ignores_a_hidden_image_tab_under_recent() {
    // Visible image tab: zoom commands target the image pixels.
    assert!(active_image_accepts_zoom(Some(TabKind::Image), false));
    // While the recent overlay is open the image tab is hidden: zoom the
    // visible window/recent surface instead.
    assert!(!active_image_accepts_zoom(Some(TabKind::Image), true));
    // Non-image tabs and no tab never take the image-zoom path.
    assert!(!active_image_accepts_zoom(Some(TabKind::Code), false));
    assert!(!active_image_accepts_zoom(Some(TabKind::Markdown), false));
    assert!(!active_image_accepts_zoom(None, false));
}

#[test]
fn image_files_are_not_treated_as_large_text_loads() {
    for path in [
        "a.png", "b.JPG", "c.jpeg", "d.webp", "e.gif", "f.svg", "g.apng", "h.jfif", "i.bmp",
        "j.ico", "k.cur", "l.tif", "m.tiff", "n.avif", "o.heic", "p.heif", "q.tga", "r.qoi",
        "s.pnm", "t.ppm", "u.pgm", "v.pbm", "w.hdr", "x.exr", "y.dds",
    ] {
        assert!(is_image_extension(Path::new(path)), "{path}");
    }
    assert!(!is_image_extension(Path::new("notes.md")));
}

fn task_offsets_in(blocks: &[Block], out: &mut Vec<usize>) {
    for block in blocks {
        match &block.kind {
            BlockKind::List { items, .. } => {
                for item in items {
                    if let Some(offset) = item.task_offset {
                        out.push(offset);
                    }
                    task_offsets_in(&item.blocks, out);
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                task_offsets_in(blocks, out);
            }
            _ => {}
        }
    }
}

fn parsed_task_offsets(text: &str) -> Vec<usize> {
    let doc = Document::parse(text);
    let mut offsets = Vec::new();
    task_offsets_in(&doc.blocks, &mut offsets);
    offsets
}

#[test]
fn task_checkbox_writeback_preserves_bom_crlf_and_cleans_temp_files() {
    let temp = TempDir::new("task-toggle");
    let path = temp.path().join("tasks.md");
    let text = "日本語の説明\r\n- [ ] タスク\r\n- [x] 済み\r\n";
    let mut raw = vec![0xEF, 0xBB, 0xBF];
    raw.extend_from_slice(text.as_bytes());
    std::fs::write(&path, &raw).expect("write task file");
    let offsets = parsed_task_offsets(text);
    assert_eq!(offsets.len(), 2);

    let outcome =
        toggle_task_checkbox_file(&path, offsets[0], true).expect("toggle first checkbox");
    match outcome {
        TaskToggleOutcome::Updated { text: updated_text } => {
            assert!(updated_text.contains("- [x] タスク\r\n- [x] 済み\r\n"));
        }
        other => panic!("expected update, got {other:?}"),
    }
    let on_disk = std::fs::read(&path).expect("read back");
    assert!(on_disk.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert_eq!(on_disk.len(), raw.len());
    assert!(on_disk.windows(2).any(|pair| pair == b"\r\n"));
    let changed = raw
        .iter()
        .zip(&on_disk)
        .filter(|(before, after)| before != after)
        .count();
    assert_eq!(changed, 1, "only the checkbox byte may change");
    assert_eq!(&on_disk[3..], text.replacen("[ ]", "[x]", 1).as_bytes());

    // Toggling an uppercase/checked marker back to unchecked works too.
    let outcome = toggle_task_checkbox_file(&path, offsets[1], false).expect("uncheck second");
    match outcome {
        TaskToggleOutcome::Updated { text: updated_text } => {
            assert!(updated_text.contains("- [x] タスク\r\n- [ ] 済み\r\n"));
        }
        other => panic!("expected update, got {other:?}"),
    }
    // No temp files remain beside the document.
    let leftovers: Vec<_> = std::fs::read_dir(temp.path())
        .expect("read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "tasks.md")
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

#[test]
fn task_checkbox_writeback_reloads_instead_of_corrupting_on_stale_offsets() {
    let temp = TempDir::new("task-stale");
    let path = temp.path().join("stale.md");
    let original = "- [ ] one\n- [ ] two\n";
    std::fs::write(&path, original).expect("write");
    let offsets = parsed_task_offsets(original);
    assert!(!offsets.is_empty());

    // External edit shifts the marker; the old offset now points at text.
    let external = "prefix line\n- [ ] one\n- [ ] two\n";
    std::fs::write(&path, external).expect("external edit");
    let outcome = toggle_task_checkbox_file(&path, offsets[0], true).expect("safe reload");
    match outcome {
        TaskToggleOutcome::Reloaded { text } => assert_eq!(text, external),
        other => panic!("expected reload, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        external,
        "stale offset must never modify the file"
    );

    // An arbitrary non-marker offset also returns the latest content only.
    let outcome = toggle_task_checkbox_file(&path, 0, true).expect("invalid offset reload");
    assert!(matches!(outcome, TaskToggleOutcome::Reloaded { .. }));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
}

#[test]
fn task_checkbox_writeback_readonly_file_reports_error_and_keeps_state() {
    let temp = TempDir::new("task-readonly");
    let path = temp.path().join("readonly.md");
    let text = "- [ ] locked\n";
    std::fs::write(&path, text).expect("write");
    let offsets = parsed_task_offsets(text);
    let original_permissions = std::fs::metadata(&path).expect("metadata").permissions();
    let mut permissions = original_permissions.clone();
    if !permissions.readonly() {
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).expect("set readonly");
    }
    let result = toggle_task_checkbox_file(&path, offsets[0], true);
    // Restore the original permissions before asserting so TempDir cleanup succeeds.
    let _ = std::fs::set_permissions(&path, original_permissions);
    assert!(result.is_err(), "read-only file must fail cleanly");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn task_checkbox_hover_labels_are_japanese() {
    assert_eq!(task_checkbox_tooltip(false), "完了にする");
    assert_eq!(task_checkbox_tooltip(true), "未完了にする");
}

#[test]
fn chunked_section_offsets_compose_for_task_writeback() {
    let temp = TempDir::new("task-chunked");
    let path = temp.path().join("chunked.md");
    let mut source = String::new();
    for i in 0..1200 {
        source.push_str(&format!(
            "paragraph {i} with enough filler text to exceed the chunk threshold.\n\n"
        ));
    }
    source.push_str("- [ ] chunk task\n");
    std::fs::write(&path, &source).expect("write large markdown");
    let chunked = ChunkedMarkdown::build(Arc::from(source.as_str()));
    assert!(chunked.sections().len() > 1);
    let section = chunked.sections().last().expect("last section");
    assert!(section.byte_range.start > 0);
    let mut doc = Document::parse(section.slice(chunked.source()));
    offset_task_checkboxes(&mut doc.blocks, section.byte_range.start);
    let mut offsets = Vec::new();
    task_offsets_in(&doc.blocks, &mut offsets);
    assert_eq!(offsets.len(), 1);
    let global = offsets[0];
    assert!(global > section.byte_range.start);
    let outcome = toggle_task_checkbox_file(&path, global, true).expect("toggle chunked task");
    assert!(matches!(outcome, TaskToggleOutcome::Updated { .. }));
    let on_disk = std::fs::read_to_string(&path).expect("read back");
    assert!(on_disk.ends_with("- [x] chunk task\n"));
    assert_eq!(on_disk.len(), source.len());
}

#[test]
fn shift_wheel_consumes_targeted_surfaces_even_when_clamped() {
    assert_eq!(
        shift_wheel_target_for(TabKind::Code, false, false, None),
        Some(ShiftWheelTarget::Code)
    );
    assert_eq!(
        shift_wheel_target_for(TabKind::Code, true, false, None),
        None
    );
    assert_eq!(
        shift_wheel_target_for(TabKind::Image, false, true, None),
        Some(ShiftWheelTarget::Image)
    );
    assert_eq!(
        shift_wheel_target_for(TabKind::Image, false, false, None),
        None
    );
    assert_eq!(
        shift_wheel_target_for(TabKind::Markdown, true, false, Some(7)),
        Some(ShiftWheelTarget::Region(7))
    );
    assert_eq!(
        shift_wheel_target_for(TabKind::Markdown, true, false, None),
        None
    );
    // At a horizontal edge the offset does not move, but the gesture is
    // still consumed so Shift+wheel never falls back to vertical scroll.
    let edge = ShiftWheelOutcome::consumed(false);
    assert!(edge.consumed && !edge.moved);
    let moved = ShiftWheelOutcome::consumed(true);
    assert!(moved.consumed && moved.moved);
    assert!(!ShiftWheelOutcome::ignored().consumed);
}

#[test]
fn image_drag_pans_opposite_to_pointer_and_clamps() {
    let drag = ImageDrag {
        start_cursor: (100.0, 100.0),
        start_scroll: (30.0, 20.0),
    };
    // Moving the pointer right/down panes the image with it, decreasing
    // the scroll offsets.
    assert_eq!(drag.pan_to((110.0, 110.0), (100.0, 50.0)), (20.0, 10.0));
    // Dragging left/up increases the scroll offsets up to their maxima.
    assert_eq!(drag.pan_to((0.0, 0.0), (100.0, 50.0)), (100.0, 50.0));
    // Overshooting past the top-left clamps to zero.
    assert_eq!(drag.pan_to((500.0, 500.0), (100.0, 50.0)), (0.0, 0.0));
}

#[test]
fn chunk_view_reestimates_parsed_heights_when_wrap_changes() {
    let source = format!("# S\n\n```\n{}\n```\n", "x".repeat(800));
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let theme = Theme::light();
    let mut view = ChunkView::default();
    view.total(&chunked, 1, 320.0, &theme, true);
    view.parse_section(&chunked, 0, 320.0, &theme, true, (0, 1));
    let wrapped = view.total(&chunked, 1, 320.0, &theme, true);
    let unwrapped = view.total(&chunked, 1, 320.0, &theme, false);
    let line_height = theme.line_height_for(theme.base_font_size);
    assert!(
        wrapped > unwrapped + line_height * 2.0,
        "wrapped {wrapped} should be much taller than unwrapped {unwrapped}"
    );
    assert_eq!(view.key.as_ref().map(|(_, key)| key.wrap), Some(false));
    let back = view.total(&chunked, 1, 320.0, &theme, true);
    assert!((back - wrapped).abs() < 0.01);
    assert_eq!(view.key.as_ref().map(|(_, key)| key.wrap), Some(true));
}

#[test]
fn chunk_view_reestimates_when_page_width_or_hard_breaks_change() {
    let source = format!("alpha\nbeta\n{}\n", "word ".repeat(400));
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let theme = Theme::light();
    let mut view = ChunkView::default();
    view.total_with_options(
        &chunked,
        1,
        1200.0,
        &theme,
        true,
        PageWidthMode::Auto,
        false,
    );
    view.parse_section_with_options(
        &chunked,
        0,
        1200.0,
        &theme,
        true,
        (0, 1),
        PageWidthMode::Auto,
        false,
    );
    let auto = view.total_with_options(
        &chunked,
        1,
        1200.0,
        &theme,
        true,
        PageWidthMode::Auto,
        false,
    );
    assert!(auto > 0.0);
    assert_eq!(
        view.key
            .as_ref()
            .map(|(_, key)| (key.page_width, key.hard_breaks)),
        Some((PageWidthMode::Auto, false))
    );
    let readable = view.total_with_options(
        &chunked,
        1,
        1200.0,
        &theme,
        true,
        PageWidthMode::Readable,
        false,
    );
    assert!(
        readable > auto,
        "readable page ({readable}) must be taller than auto ({auto}) at 1200px"
    );
    assert_eq!(
        view.key
            .as_ref()
            .map(|(_, key)| (key.page_width, key.hard_breaks)),
        Some((PageWidthMode::Readable, false))
    );

    let soft = view.total_with_options(
        &chunked,
        1,
        1200.0,
        &theme,
        true,
        PageWidthMode::Readable,
        false,
    );
    let hard = view.total_with_options(
        &chunked,
        1,
        1200.0,
        &theme,
        true,
        PageWidthMode::Readable,
        true,
    );
    assert!(
        hard > soft,
        "hard breaks ({hard}) must be taller than soft breaks ({soft})"
    );
    assert_eq!(
        view.key
            .as_ref()
            .map(|(_, key)| (key.page_width, key.hard_breaks)),
        Some((PageWidthMode::Readable, true))
    );
}

#[test]
fn fixed_scroll_doc_bar_reserves_bottom_edge_and_hit_tests_reverse_draw_order() {
    let Some(mut fonts) = test_fonts() else {
        return;
    };
    let theme = Theme::light();
    let long: String = (0..200)
        .map(|index| (b'a' + (index % 26) as u8) as char)
        .collect();
    let doc = Document::parse(&format!("```\n{long}\n```\n"));
    let mut renderer = Renderer::new();
    renderer.set_page_width(PageWidthMode::FixedScroll);
    let width = 300.0;
    let height = 200.0;
    let mut canvas = qmdv_render::canvas::Canvas::new(width as u32, height as u32);
    renderer.render(
        &mut fonts,
        Frame {
            doc: &doc,
            scroll_y: 0.0,
            width,
            height,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
    );
    assert!(renderer.doc_max_h_scroll() > 0.0);
    let rect = Rect::new(0.0, 0.0, width, height);
    let bar_h = 8.0;
    let bars = horizontal_scrollbars_for(TabKind::Markdown, &renderer, rect, bar_h);
    let doc_bar = bars
        .iter()
        .find(|(target, _)| *target == HScrollTarget::Doc)
        .expect("document horizontal scrollbar");
    assert!(
        (doc_bar.1.track.y + doc_bar.1.track.height - (rect.y + rect.height)).abs() < 0.01,
        "document bar must sit on the viewport bottom edge"
    );
    let region_bar = bars
        .iter()
        .find(|(target, _)| matches!(target, HScrollTarget::Region(_)))
        .expect("markdown region horizontal scrollbar");
    assert!(
        region_bar.1.track.y + region_bar.1.track.height <= doc_bar.1.track.y + 0.01,
        "region bar must stop above the document bar"
    );
    assert!(
        matches!(bars.last(), Some((HScrollTarget::Doc, _))),
        "document bar is drawn last (top-most)"
    );
    let x = doc_bar.1.track.x + doc_bar.1.track.width * 0.5;
    let y = doc_bar.1.track.y + doc_bar.1.track.height * 0.5;
    let (target, _, _) = hscrollbar_hit_in(&bars, x, y).expect("doc bar hit");
    assert_eq!(target, HScrollTarget::Doc);
    // Overlapping bars: the last-drawn (top-most) bar wins hit testing.
    let overlapping = vec![
        (HScrollTarget::Region(3), doc_bar.1),
        (HScrollTarget::Doc, doc_bar.1),
    ];
    let (target, _, _) = hscrollbar_hit_in(&overlapping, x, y).expect("top-most hit");
    assert_eq!(target, HScrollTarget::Doc);
    let (target, _, _) = hscrollbar_hit_in(&overlapping[..1], x, y).expect("region hit");
    assert_eq!(target, HScrollTarget::Region(3));
}

#[test]
fn chunked_copy_preserves_long_unwrapped_code_lines() {
    let Some(mut fonts) = test_fonts() else {
        return;
    };
    let theme = Theme::light();
    let long: String = (0..700)
        .map(|index| (b'a' + (index % 26) as u8) as char)
        .collect();
    let source = format!("# H\n\n```\n{long}\n```\n");
    let chunked = ChunkedMarkdown::build(Arc::from(source));
    let width = 240.0;
    let height = 200.0;
    let mut view = ChunkView::default();
    view.total_with_options(
        &chunked,
        1,
        width,
        &theme,
        false,
        PageWidthMode::Auto,
        false,
    );
    assert!(view.ensure_composite_with_options(
        &chunked,
        0.0,
        height,
        width,
        &theme,
        false,
        PageWidthMode::Auto,
        false,
    ));
    let composite = view.composite.as_ref().expect("composite");
    let start_y = composite.start_y;
    let mut renderer = Renderer::new();
    renderer.set_wrap_lines(false);
    let mut canvas = qmdv_render::canvas::Canvas::new(width as u32, height as u32);
    renderer.render_in_marked_offset(
        &mut fonts,
        Frame {
            doc: &composite.doc,
            scroll_y: 0.0,
            width,
            height,
            canvas: &mut canvas.as_mut(),
            theme: &theme,
        },
        (0.0, 0.0),
        Some(Rect::new(0.0, 0.0, width, height)),
        &Highlights::default(),
        start_y,
    );
    let snapshot_line = renderer
        .snapshot()
        .expect("snapshot")
        .lines
        .iter()
        .find(|line| line.h_region.is_some() && !line.fragments.is_empty())
        .expect("code line in snapshot");
    let anchor = (
        snapshot_line.x,
        snapshot_line.y + start_y + snapshot_line.height * 0.5,
    );
    let focus = (1_000_000.0, anchor.1);
    let snapshot_selection = renderer
        .selection_at_document(anchor, focus)
        .expect("snapshot selection");
    let truncated = renderer.selection_text(&snapshot_selection);
    assert!(
        truncated.len() < long.len(),
        "viewport snapshot should be horizontally sliced in this fixture"
    );
    let copied = chunked_selection_text(
        &mut renderer,
        &mut fonts,
        view.composite.as_ref(),
        width,
        &theme,
        anchor,
        focus,
    )
    .expect("chunked full copy");
    assert_eq!(copied, long, "chunked copy truncated the long code line");
}

#[test]
fn animation_deadline_wakes_and_requests_redraw_without_input() {
    let t0 = Instant::now();
    let d1 = t0 + Duration::from_millis(80);
    let d2 = t0 + Duration::from_millis(160);
    let mut scheduled = None;

    // No visible animations -> Idle and no deadline stored.
    assert_eq!(
        advance_animation_deadline(&mut scheduled, t0, false, |_| Some(d1)),
        AnimationTick::Idle
    );
    assert_eq!(scheduled, None);

    // First tick with visible animations stores the computed deadline.
    assert_eq!(
        advance_animation_deadline(&mut scheduled, t0, true, |_| Some(d1)),
        AnimationTick::WaitUntil(d1)
    );
    assert_eq!(scheduled, Some(d1));

    // Before the deadline expires, keep waiting for the same deadline.
    let before = t0 + Duration::from_millis(40);
    assert_eq!(
        advance_animation_deadline(&mut scheduled, before, true, |_| {
            panic!("must not recompute before scheduled deadline")
        }),
        AnimationTick::WaitUntil(d1)
    );
    assert_eq!(scheduled, Some(d1));

    // Once the deadline is reached, emit RedrawNow and clear scheduled.
    assert_eq!(
        advance_animation_deadline(&mut scheduled, d1, true, |_| {
            panic!("must fire redraw before recomputing")
        }),
        AnimationTick::RedrawNow
    );
    assert_eq!(scheduled, None);

    // After the redraw recomputes the next frame deadline, WaitUntil(d2).
    assert_eq!(
        advance_animation_deadline(&mut scheduled, d1, true, |_| Some(d2)),
        AnimationTick::WaitUntil(d2)
    );
    assert_eq!(scheduled, Some(d2));

    // Scrolling away clears the scheduled deadline immediately.
    assert_eq!(
        advance_animation_deadline(&mut scheduled, d1, false, |_| Some(d2)),
        AnimationTick::Idle
    );
    assert_eq!(scheduled, None);
}

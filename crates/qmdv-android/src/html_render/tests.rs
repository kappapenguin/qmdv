use super::{
    MAX_CELL_ALIGN_SPANS, MAX_CODE_FENCE_LABEL_BYTES, MAX_MARKDOWN_BYTES, MAX_RENDER_BLOCKS,
    MAX_RENDER_HTML_BYTES, MAX_RENDER_LINES, is_binary_bytes, is_markdown_filename, render_code,
    render_markdown, render_markdown_json,
};

fn html(markdown: &str) -> String {
    render_markdown(markdown, false).html
}

/// Only the rendered document body (the page also embeds the CSS, which
/// mentions class names such as `markdown-alert`).
fn body(markdown: &str) -> String {
    let page = html(markdown);
    let start = page.find("<main class=\"markdown-body\">").expect("main");
    let end = page.rfind("</main>").expect("main end");
    page[start..end].to_owned()
}

#[test]
fn toc_and_heading_ids_are_extracted() {
    let result = render_markdown("# Title\n\n## 日本語の節\n\ntext\n\n### Deep\n", false);
    assert_eq!(result.toc.len(), 3);
    assert_eq!(result.toc[0].level, 1);
    assert_eq!(result.toc[0].slug, "title");
    assert_eq!(result.toc[1].text, "日本語の節");
    assert_eq!(result.toc[2].level, 3);
    assert!(result.html.contains("<h1 id=\"title\" data-src-start="));
    assert!(result.html.contains("id=\"日本語の節\""));
    // Duplicate headings get numeric suffixes from qmdv-core.
    let result = render_markdown("# A\n\n# A\n", false);
    assert_eq!(result.toc[1].slug, "a-1");
}

#[test]
fn heading_links_and_inline_formatting_render() {
    let rendered = html(
        "**bold** *em* ~~gone~~ `code` <kbd>Ctrl</kbd> E<sup>2</sup> H<sub>2</sub>O<br>tail\n",
    );
    for needle in [
        ">bold</strong>",
        ">em</em>",
        ">gone</del>",
        ">code</code>",
        "<kbd>Ctrl</kbd>",
        "<sup>2</sup>",
        "<sub>2</sub>",
        "<br>",
    ] {
        assert!(rendered.contains(needle), "missing {needle}: {rendered}");
    }
}

#[test]
fn lists_tasks_and_nested_items_render() {
    let rendered = html("- [x] done\n- [ ] todo\n  - nested\n");
    assert!(rendered.contains("contains-task-list"));
    assert!(rendered.contains("qmdv-task-cb"), "{rendered}");
    assert!(rendered.contains("data-task-offset=\""), "{rendered}");
    assert!(rendered.contains(" checked>"), "{rendered}");
    assert!(!rendered.contains("checked disabled"), "{rendered}");
    assert!(rendered.contains("task-list-item"));
    assert!(rendered.contains("nested"));

    let rendered = html("3. three\n4. four\n");
    assert!(rendered.contains("<ol start=\"3\""), "{rendered}");
}

#[test]
fn all_github_alerts_render_with_their_class() {
    for (marker, class, label) in [
        ("NOTE", "markdown-alert-note", "NOTE"),
        ("TIP", "markdown-alert-tip", "TIP"),
        ("IMPORTANT", "markdown-alert-important", "IMPORTANT"),
        ("WARNING", "markdown-alert-warning", "WARNING"),
        ("CAUTION", "markdown-alert-caution", "CAUTION"),
    ] {
        let markdown = format!("> [!{marker}]\n> body\n");
        let rendered = html(&markdown);
        assert!(rendered.contains(class), "{marker}: {rendered}");
        assert!(
            rendered.contains(&format!("<span>{label}</span>")),
            "{marker}: {rendered}"
        );
        assert!(
            rendered.contains("qmdv-alert-icon"),
            "{marker} alert title has no inline SVG icon: {rendered}"
        );
    }
    let plain = body("> quoted\n");
    assert!(plain.contains("<blockquote"));
    assert!(!plain.contains("markdown-alert"));
}

#[test]
fn footnotes_link_to_the_appended_definitions() {
    let rendered = html("text[^note]\n\n[^note]: the definition\n");
    assert!(rendered.contains("href=\"#fn-1\""), "{rendered}");
    assert!(rendered.contains("id=\"fnref-1\""), "{rendered}");
    assert!(rendered.contains("id=\"fn-1\""), "{rendered}");
    // The target id exists exactly once, on the `<li>`, not twice on the
    // `<ol>` and the item.
    assert_eq!(rendered.matches("id=\"fn-1\"").count(), 1, "{rendered}");
    assert!(rendered.contains("qmdv-footnote-backref"));
    assert!(rendered.contains("the definition"));
    // The synthetic footnote heading is not part of the outline.
    assert!(
        render_markdown("text[^n]\n\n[^n]: d\n", false)
            .toc
            .is_empty()
    );
}

#[test]
fn details_render_summary_and_content() {
    let rendered =
        html("<details open>\n<summary>More</summary>\n\ninner **body**\n\n</details>\n");
    assert!(rendered.contains("<details open"), "{rendered}");
    assert!(rendered.contains("<summary>More</summary>"), "{rendered}");
    assert!(rendered.contains(">body</strong>"), "{rendered}");
    let closed = html("<details>\n<summary>S</summary>\n\nbody\n\n</details>\n");
    assert!(closed.contains("<details"), "{closed}");
    assert!(!closed.contains("<details open"));
}

#[test]
fn tables_render_header_body_and_alignment() {
    let rendered = html("| a | b | c |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n");
    assert!(rendered.contains("<table>"));
    assert!(rendered.contains("<thead>"));
    assert!(rendered.contains("<tbody>"));
    assert!(rendered.contains("style=\"text-align:left\""), "{rendered}");
    assert!(rendered.contains("style=\"text-align:center\""));
    assert!(rendered.contains("style=\"text-align:right\""));
    assert!(rendered.contains("<th"));
    assert!(rendered.contains("<td"));
}

#[test]
fn math_and_mermaid_containers_escape_their_source() {
    let rendered = html("Euler: $e^{i\\pi} + 1 = 0$\n\n$$\n\\frac{1}{2}\n$$\n");
    assert!(
        rendered.contains("class=\"qmdv-math-inline\""),
        "{rendered}"
    );
    assert!(
        rendered.contains("data-tex=\"e^{i\\pi} + 1 = 0\""),
        "{rendered}"
    );
    assert!(rendered.contains("class=\"qmdv-math-block\""));

    let rendered = html("$a < b$\n");
    assert!(rendered.contains("data-tex=\"a &lt; b\""), "{rendered}");

    let rendered = html("```mermaid\nflowchart TD\n  A[\"<x>\"] --> B\n```\n");
    assert!(
        rendered.contains("<div class=\"mermaid qmdv-mermaid\""),
        "{rendered}"
    );
    assert!(rendered.contains("&lt;x&gt;"), "{rendered}");
    assert!(!rendered.contains("<x>"), "{rendered}");
}

#[test]
fn dangerous_html_and_schemes_never_survive() {
    let rendered = html(
        "[x](javascript:alert(1))\n\n\
         [v](vbscript:msgbox(1))\n\n\
         [d](data:text/html,<script>x</script>)\n\n\
         [b](blob:https://example.com/id)\n\n\
         [a](about:blank)\n\n\
         [s](srcdoc:<script>x</script>)\n\n\
         <script>alert(1)</script>\n\n\
         <img src=x onerror=alert(2)>\n\n\
         [ok](https://example.com/a)\n\n\
         [local](other.md)\n\n\
         [file](file:///C:/docs/a.md)\n\n\
         [vscode](vscode://file/C:/docs/a.md:10:5)\n\n\
         [obsidian](obsidian://open?vault=notes)\n\n\
         [tel](tel:+81-3-1234-5678)\n\n\
         [ftp](ftp://example.com/x)\n",
    );
    for blocked in [
        "href=\"javascript:",
        "href=\"vbscript:",
        "href=\"data:",
        "href=\"blob:",
        "href=\"about:",
        "href=\"srcdoc:",
    ] {
        assert!(!rendered.contains(blocked), "blocked {blocked}: {rendered}");
    }
    assert!(!rendered.contains("<script>alert"), "{rendered}");
    assert!(!rendered.contains("onerror="), "{rendered}");
    for allowed in [
        "href=\"https://example.com/a\"",
        "href=\"file:///C:/docs/a.md\"",
        "href=\"vscode://file/C:/docs/a.md:10:5\"",
        "href=\"obsidian://open?vault=notes\"",
        "href=\"tel:+81-3-1234-5678\"",
        "href=\"ftp://example.com/x\"",
    ] {
        assert!(rendered.contains(allowed), "missing {allowed}: {rendered}");
    }
    assert!(rendered.contains("rel=\"noopener noreferrer\""));
    // Relative links are inert (no navigation to the document directory)
    // and are `<span>`s, so tapping them cannot jump to the page top.
    assert!(
        rendered.contains("<span class=\"qmdv-file-link\""),
        "{rendered}"
    );
    assert!(!rendered.contains("href=\"#\" class=\"qmdv-file-link\""));
    // Unknown inline tags are shown as escaped text, never as markup.
    let unknown = html("<custom-tag>hello</custom-tag>\n");
    assert!(unknown.contains("&lt;custom-tag&gt;"), "{unknown}");
    assert!(!unknown.contains("<custom-tag>"), "{unknown}");
    // Raw HTML blocks are escaped too.
    let raw = html("<table><tr><td>rawblock</td></tr></table>\n");
    assert!(!raw.contains("<table><tr>"), "{raw}");
    assert!(raw.contains("rawblock"), "{raw}");
}

#[test]
fn images_are_placeholders_and_remote_images_use_data_remote_src_only() {
    let rendered = html("![local pic](assets/pic.png)\n\n![remote](https://example.com/a.png)\n");
    assert!(rendered.contains("class=\"qmdv-image\""), "{rendered}");
    assert!(
        rendered.contains("data-src=\"assets/pic.png\""),
        "{rendered}"
    );
    assert!(
        rendered.contains("<img class=\"qmdv-md-img\""),
        "{rendered}"
    );
    assert!(rendered.contains("qmdv-image-fallback"), "{rendered}");
    assert!(rendered.contains("pic.png"), "{rendered}");
    // No src is emitted for local files: the WebView must not request a
    // content:// URI; the host resolves it to a local-media token instead.
    assert!(!rendered.contains(" src=\"assets"), "{rendered}");
    // Remote images keep their URL only in data-remote-src; never emit a
    // direct src so the WebView cannot fetch external origins itself.
    assert!(
        rendered.contains("<span class=\"qmdv-image\" role=\"img\" alt=\"remote\" data-remote-src=\"https://example.com/a.png\">"),
        "{rendered}"
    );
    assert!(
        rendered.contains("<img class=\"qmdv-md-img\" data-remote-src=\"https://example.com/a.png\" alt=\"remote\">"),
        "{rendered}"
    );
    assert!(
        !rendered.contains(" src=\"https://example.com/a.png\""),
        "{rendered}"
    );
    assert!(!rendered.contains(" qmdv-image-blocked"), "{rendered}");
    assert!(
        !rendered.contains("class=\"qmdv-image-blocked\""),
        "{rendered}"
    );
}

#[test]
fn remote_http_and_https_images_emit_data_remote_src() {
    for (url, escaped) in [
        (
            "http://example.com/pic.png?x=1#frag",
            "http://example.com/pic.png?x=1#frag",
        ),
        (
            "https://cdn.example.org/a/b.png",
            "https://cdn.example.org/a/b.png",
        ),
        ("HTTPS://Example.COM/Pic.PNG", "HTTPS://Example.COM/Pic.PNG"),
        (
            "https://example.com/a.png?x=1&y=2",
            "https://example.com/a.png?x=1&amp;y=2",
        ),
    ] {
        let markdown = format!("![logo]({url})\n");
        let rendered = body(&markdown);
        assert!(
            rendered.contains(&format!("data-remote-src=\"{escaped}\"")),
            "{url} must emit data-remote-src: {rendered}"
        );
        assert!(
            !rendered.contains("qmdv-image-blocked"),
            "{url}: {rendered}"
        );
        assert!(
            !rendered.contains(" src=\""),
            "{url} must not emit src: {rendered}"
        );
    }
}

#[test]
fn remote_image_url_validation_rejects_unsafe_or_malformed_urls() {
    for url in [
        "https://",
        "http://",
        "http:///path.png",
        "https://@example.com/a.png",
        "https://user:pass@example.com/a.png",
        "https://example.com\\evil/a.png",
        "https://appassets.androidplatform.net/local-media/m1",
        "http://appassets.androidplatform.net/remote-media/r1",
        "javascript:alert(1)",
        "data:image/png;base64,AAAA",
        "file:///C:/pic.png",
    ] {
        let markdown = format!("![bad]({url})\n");
        let rendered = body(&markdown);
        assert!(
            rendered.contains("qmdv-image-blocked"),
            "{url} must stay blocked: {rendered}"
        );
        assert!(
            !rendered.contains("data-remote-src"),
            "{url} must not emit a remote placeholder: {rendered}"
        );
    }
}

#[test]
fn inline_badge_images_remain_inline_friendly() {
    let rendered =
        body("[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)\n");
    assert!(
        rendered
            .contains("data-remote-src=\"https://img.shields.io/badge/License-MIT-yellow.svg\""),
        "{rendered}"
    );
    assert!(
        rendered.contains("class=\"qmdv-file-link\" data-path=\"LICENSE\""),
        "{rendered}"
    );
    // Loaded images size naturally inside the inline-block wrapper instead
    // of forcing a block-level image box.
    let style = super::STYLE;
    assert!(style.contains(".qmdv-image.is-loaded .qmdv-md-img {\n    display: inline-block;"));
    assert!(style.contains("max-width: 100%;\n    height: auto;"));
}

#[test]
fn relative_images_keep_parent_segments_and_encoding_for_the_host() {
    let rendered = body(
        "![up](../shared/pic.png)\n\n\
         ![escape](../../outside.png)\n\n\
         ![encoded](my%20pic%251.png?raw=1#frag)\n\n\
         ![backslash](..\\shared\\win.png)\n",
    );
    assert!(
        rendered.contains("data-src=\"../shared/pic.png\""),
        "{rendered}"
    );
    assert!(
        !rendered.contains("data-src=\"shared/pic.png\""),
        "leading ../ must not be collapsed in Rust: {rendered}"
    );
    assert!(
        rendered.contains("data-src=\"../../outside.png\""),
        "escaping paths are preserved for the host to reject: {rendered}"
    );
    assert!(
        rendered.contains("data-src=\"my%20pic%251.png\""),
        "percent-encoding must be decoded only once, by the host: {rendered}"
    );
    assert!(
        rendered.contains("data-src=\"..\\shared\\win.png\""),
        "{rendered}"
    );
    assert!(!rendered.contains("qmdv-image-blocked"));
}

#[test]
fn non_relative_image_urls_are_blocked() {
    for url in [
        "file:///C:/pic.png",
        "javascript:alert(1)",
        "data:image/png;base64,AAAA",
        "/absolute/pic.png",
        "//host/share/pic.png",
        "\\\\server\\share\\pic.png",
        "C:\\pic.png",
        "C:/pic.png",
        "~/pic.png",
        "#frag",
    ] {
        let markdown = format!("![blocked]({url})\n");
        let rendered = body(&markdown);
        assert!(
            rendered.contains("qmdv-image-blocked"),
            "{url} must be blocked: {rendered}"
        );
        assert!(
            !rendered.contains("qmdv-md-img"),
            "{url} must not emit a placeholder: {rendered}"
        );
        assert!(!rendered.contains("data-src="), "{url}: {rendered}");
        assert!(!rendered.contains("data-remote-src="), "{url}: {rendered}");
    }
}

#[test]
fn code_blocks_are_syntax_highlighted() {
    let rendered = html("```rust\nfn main() {\n    let s = \"hi\";\n}\n```\n");
    assert!(rendered.contains("<pre class=\"qmdv-code\""), "{rendered}");
    assert!(rendered.contains("language-rust"));
    assert!(rendered.contains("class=\"hl-"), "{rendered}");
    assert!(
        rendered.contains("html[data-theme=\"light\"] .hl-"),
        "{rendered}"
    );
    assert!(rendered.contains("fn"), "{rendered}");
}

#[test]
fn fenced_code_block_header_shows_filename_language_and_copy() {
    let rendered = body("```rust:src/main.rs\nfn main() {}\n```\n");
    assert!(rendered.contains("class=\"qmdv-code-block\""), "{rendered}");
    assert!(
        rendered.contains("class=\"qmdv-code-header\""),
        "{rendered}"
    );
    assert!(
        rendered.contains("qmdv-code-title\">src/main.rs<"),
        "{rendered}"
    );
    assert!(rendered.contains("qmdv-code-lang\">rust<"), "{rendered}");
    assert!(rendered.contains("qmdv-copy"), "{rendered}");
    assert!(rendered.contains("<svg"), "copy button must be icon-only");
    assert!(
        !rendered.contains(">コピー</button>"),
        "copy button must not contain a text label: {rendered}"
    );
    assert!(
        rendered.contains("onclick=\"qmdvCopyCode(this)\""),
        "{rendered}"
    );
    // The header must be a sibling of `<pre>`, never inside it.
    let pre = rendered.find("<pre class=\"qmdv-code\"").expect("pre");
    let header = rendered.find("qmdv-code-header").expect("header");
    assert!(header < pre, "{rendered}");
    assert!(rendered.contains("language-rust"), "{rendered}");
}

#[test]
fn fenced_code_block_without_language_is_labelled_text() {
    let rendered = body("```\nplain\n```\n");
    assert!(rendered.contains("qmdv-code-lang\">text<"), "{rendered}");
    assert!(!rendered.contains("language-"), "{rendered}");
}

#[test]
fn code_block_filename_and_language_are_escaped() {
    let rendered = body("```rust:<script>alert(1)</script>\nbody\n```\n");
    assert!(!rendered.contains("<script>alert"), "{rendered}");
    assert!(rendered.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    let rendered = body("```<script>\nbody\n```\n");
    assert!(!rendered.contains("<script>body"), "{rendered}");
    assert!(
        rendered.contains("qmdv-code-lang\">&lt;script&gt;<"),
        "{rendered}"
    );
}

#[test]
fn oversized_code_fence_labels_are_clamped_and_budgeted() {
    // A multi-megabyte fence info string must not be echoed as-is (or
    // escape into up to 6x HTML): filename/language are clamped to 256
    // bytes on a character boundary before escaping.
    let long = "<".repeat(MAX_MARKDOWN_BYTES / 2);

    let filename_markdown = format!("```ts:{long}\nbody\n```\n");
    let filename_result = render_markdown(&filename_markdown, false);
    assert!(
        filename_result.html.len() < 128 * 1024,
        "filename label bypassed clamp: {} bytes",
        filename_result.html.len()
    );
    let clamped = "&lt;".repeat(256);
    assert!(
        filename_result
            .html
            .contains(&format!("qmdv-code-title\">{clamped}</span>")),
        "filename label was not clamped to 256 escaped characters"
    );

    let lang_markdown = format!("```{long}\nbody\n```\n");
    let lang_result = render_markdown(&lang_markdown, false);
    assert!(
        lang_result.html.len() < 128 * 1024,
        "language label bypassed clamp: {} bytes",
        lang_result.html.len()
    );
    assert!(
        lang_result
            .html
            .contains(&format!("qmdv-code-lang\">{clamped}</span>")),
        "language label was not clamped to 256 escaped characters"
    );
    assert!(
        lang_result.html.contains(&format!("language-{clamped}")),
        "code class language was not clamped"
    );

    // Many clamped-but-large headers still stop at MAX_RENDER_HTML_BYTES
    // (reserved before each header is emitted) and stay balanced.
    let fence = format!("```ts:{}\n```\n", "<".repeat(256));
    let markdown = fence.repeat(6_000);
    assert!(markdown.len() < MAX_MARKDOWN_BYTES);
    let result = render_markdown(&markdown, false);
    let start = result
        .html
        .find("<main class=\"markdown-body\">")
        .expect("main");
    let end = result.html.rfind("</main>").expect("main end");
    let rendered = &result.html[start..end];
    assert!(
        rendered.len() <= MAX_RENDER_HTML_BYTES,
        "body was not bounded: {} bytes",
        rendered.len()
    );
    assert!(result.html.len() < MAX_RENDER_HTML_BYTES + 256 * 1024);
    assert!(
        result
            .html
            .contains("出力が大きすぎるため先頭 8 MiB のみ表示します"),
        "HTML byte-cap banner missing"
    );
    let opened = result
        .html
        .matches("<div class=\"qmdv-code-block\"")
        .count();
    let closed = result.html.matches("</code></pre>\n</div>\n").count();
    assert!(opened > 0, "no code blocks rendered");
    assert_eq!(opened, closed, "code blocks must stay balanced");
}

#[test]
fn dense_highlighted_code_line_cannot_overrun_the_html_byte_cap() {
    // Fill most of the page body with one escaped-plain code block, then a
    // single heavily tokenized line whose old `len * 6` estimate passed
    // but whose real highlighted span markup exceeded the remaining budget.
    let filler = "<".repeat(1_500_000);
    let dense = "0 ".repeat(166_000); // 332_000 bytes, 166k highlighted spans
    let markdown = format!("```text\n{filler}\n```\n```text\n{dense}\n```\n");
    assert!(markdown.len() < MAX_MARKDOWN_BYTES);
    let result = render_markdown(&markdown, false);
    assert!(
        result.html.len() < MAX_RENDER_HTML_BYTES + 256 * 1024,
        "HTML output was not bounded: {} bytes",
        result.html.len()
    );
    assert!(
        result
            .html
            .contains("出力が大きすぎるため先頭 8 MiB のみ表示します"),
        "HTML byte-cap banner missing"
    );
    let start = result
        .html
        .find("<main class=\"markdown-body\">")
        .expect("main");
    let end = result.html.rfind("</main>").expect("main end");
    let rendered = &result.html[start..end];
    assert!(
        rendered.matches("<span").count() == rendered.matches("</span>").count(),
        "highlight spans must stay balanced when the budget stops a line"
    );
    assert!(
        rendered.matches("<code").count() == rendered.matches("</code>").count(),
        "code tags must stay balanced when the budget stops a line"
    );
    assert!(
        result.html.contains("qmdv-code-block"),
        "code blocks missing"
    );
}

#[test]
fn render_code_clamps_huge_filenames_and_budgets_the_header() {
    // A multi-megabyte display name must be clamped before escaping and the
    // expanded header must stay inside the page body budget.
    let huge_name = "<".repeat(200_000);
    let page = render_code("fn main() {}\n", &huge_name, false);
    assert!(
        page.len() < 128 * 1024,
        "huge filename was not clamped: {} bytes",
        page.len()
    );
    let clamped = "&lt;".repeat(MAX_CODE_FENCE_LABEL_BYTES);
    assert!(
        page.contains(&format!("qmdv-code-title\">{clamped}</span>")),
        "filename was not clamped to 256 escaped characters"
    );
    assert!(page.contains("qmdvCopyFile()"), "{page}");
    assert!(
        !page.contains("<p class=\"qmdv-truncated\">"),
        "a clamped header must not truncate the code"
    );

    // Huge filename plus a body that expands past the 8 MiB HTML cap: the
    // header bytes are part of the budget, the output stays bounded and
    // the markup stays balanced.
    let dense = "<".repeat(MAX_MARKDOWN_BYTES - 1024);
    let page = render_code(&dense, &huge_name, false);
    let start = page.find("<main class=\"markdown-body\">").expect("main");
    let end = page.rfind("</main>").expect("main end");
    let rendered = &page[start..end];
    assert!(
        rendered.len() <= MAX_RENDER_HTML_BYTES + 256 * 1024,
        "body was not bounded with a huge header: {} bytes",
        rendered.len()
    );
    assert!(
        rendered.contains(&format!("qmdv-code-title\">{clamped}</span>")),
        "clamped filename missing in truncated page"
    );
    assert!(
        rendered.contains("出力が大きすぎるため先頭 8 MiB のみ表示します"),
        "HTML byte-cap banner missing"
    );
    assert_eq!(rendered.matches("<pre ").count(), 1, "{rendered}");
    assert_eq!(rendered.matches("</pre>").count(), 1, "{rendered}");
    assert_eq!(
        rendered.matches("<span").count(),
        rendered.matches("</span>").count(),
        "highlight spans must stay balanced when the budget stops a line"
    );
}

#[test]
fn render_code_numbers_and_highlights_lines() {
    let page = render_code("fn main() {\n    println!(\"hi\");\n}\n", "main.rs", false);
    assert!(page.contains("class=\"qmdv-file-header\""), "{page}");
    assert!(page.contains("qmdv-code-title\">main.rs<"), "{page}");
    assert!(page.contains("onclick=\"qmdvCopyFile()\""), "{page}");
    assert!(page.contains("qmdv-copy"), "{page}");
    assert!(page.contains("<svg"), "copy button must be icon-only");
    assert!(
        !page.contains(">コピー</button>"),
        "copy button must not contain a text label: {page}"
    );
    assert!(page.contains("class=\"ln\">1<"), "{page}");
    assert!(page.contains("class=\"ln\">2<"), "{page}");
    assert!(page.contains("class=\"ln\">3<"), "{page}");
    assert!(page.contains("class=\"hl-"), "{page}");
    assert!(page.contains("html[data-theme=\"dark\"] .hl-"), "{page}");
    assert!(page.contains("println!"));
    assert_eq!(MAX_RENDER_LINES, 20_000);

    let escaped = render_code("let s = \"<script>alert(1)</script>\";\n", "x.js", false);
    assert!(escaped.contains("&lt;script&gt;"), "{escaped}");
    assert!(!escaped.contains("<script>alert"), "{escaped}");
}

#[test]
fn large_code_files_highlight_in_one_forward_pass() {
    // > 512 KiB: the old `spans_for_line` path re-parsed from a checkpoint
    // for every line (O(N x 100)); the forward `LineHighlighter` pass is
    // O(N) and must still produce coloured spans.
    let mut source = String::with_capacity(700 * 1024);
    while source.len() < 600 * 1024 {
        source.push_str("fn qmdv_large_function() -> usize { return 42; }\n");
    }
    assert!(source.len() > qmdv_highlight::MAX_FULL_FILE_BYTES);
    assert!(source.len() < qmdv_highlight::MAX_CHECKPOINT_FILE_BYTES);
    let page = render_code(&source, "large.rs", true);
    assert!(page.contains("qmdv-code-file"), "code page missing");
    assert!(page.contains("qmdv_large_function"), "content missing");
    assert!(page.contains("class=\"hl-"), "no highlighted spans");
    assert!(
        !page.contains("<p class=\"qmdv-truncated\">"),
        "unexpected truncation"
    );
}

#[test]
fn oversized_code_is_truncated_with_a_banner() {
    // 300-byte lines stay below MAX_RENDER_LINES, so only the new byte
    // clamp can produce the banner (the old code silently cut the tail).
    let line = "a".repeat(300) + "\n";
    let source = line.repeat(MAX_MARKDOWN_BYTES / line.len() + 16);
    assert!(source.len() > MAX_MARKDOWN_BYTES);
    let page = render_code(&source, "large.txt", false);
    assert!(
        page.contains("<p class=\"qmdv-truncated\">"),
        "banner missing"
    );
    assert!(page.contains("先頭 4 MiB"), "banner text missing");
}

#[test]
fn excessive_block_count_is_truncated_with_a_banner() {
    // 4 MiB of very short lines passes the byte cap but would create an
    // enormous DOM; the block cap must stop early and explain itself.
    let source = "a\n\n".repeat(MAX_RENDER_BLOCKS + 250);
    assert!(source.len() < MAX_MARKDOWN_BYTES);
    let result = render_markdown(&source, false);
    assert!(
        result
            .html
            .contains("<p class=\"qmdv-truncated\">ブロック数が多すぎる"),
        "block truncation banner missing"
    );
    assert_eq!(
        result.html.matches(">a</p>").count(),
        MAX_RENDER_BLOCKS,
        "rendering must stop at the block cap"
    );
    assert_eq!(result.toc.len(), 0);
}

#[test]
fn oversized_list_is_truncated_at_the_block_cap() {
    // One top-level list with thousands of items: counting only the list
    // block would still build an enormous DOM, so items are charged too.
    let source = "- item\n".repeat(MAX_RENDER_BLOCKS + 250);
    assert!(source.len() < MAX_MARKDOWN_BYTES);
    let result = render_markdown(&source, false);
    assert!(
        result
            .html
            .contains("<p class=\"qmdv-truncated\">ブロック数が多すぎる"),
        "list truncation banner missing"
    );
    let items = result.html.matches("<li data-src-start=").count();
    assert!(items > 0, "no list items rendered");
    assert!(items < MAX_RENDER_BLOCKS, "list was not capped: {items}");
    // The list markup stays balanced for the truncated page.
    assert!(result.html.contains("</ul>"));
}

#[test]
fn massive_inline_image_flood_is_bounded_by_the_html_byte_cap() {
    // 900 KiB of Markdown expands to ~15 MiB of placeholder markup; the
    // page-level byte cap must stop early and close the paragraph cleanly.
    let source = "![x](a) ".repeat(100_000);
    assert!(source.len() < MAX_MARKDOWN_BYTES);
    let result = render_markdown(&source, false);
    assert!(
        result.html.len() < MAX_RENDER_HTML_BYTES + 256 * 1024,
        "HTML output was not bounded: {} bytes",
        result.html.len()
    );
    assert!(
        result
            .html
            .contains("出力が大きすぎるため先頭 8 MiB のみ表示します"),
        "HTML byte-cap banner missing"
    );
    let start = result.html.find("<main class=\"markdown-body\">").unwrap();
    let end = result.html.rfind("</main>").unwrap();
    let rendered = &result.html[start..end];
    let opened = rendered.matches("<span class=\"qmdv-image\"").count();
    let closed = rendered.matches("</span></span>").count();
    assert!(opened > 0, "no images rendered");
    assert_eq!(opened, closed, "image placeholders must be balanced");
    assert!(
        rendered.contains("</p>\n<p class=\"qmdv-truncated\">出力が大きすぎる"),
        "paragraph must close before the truncation banner"
    );
    assert_eq!(result.toc.len(), 0);
}

#[test]
fn oversized_markdown_is_truncated_at_a_character_boundary() {
    let mut source = String::with_capacity(MAX_MARKDOWN_BYTES + 128 * 1024);
    source.push_str("# Start\n\n");
    // Multi-byte characters so the 4 MiB cut has to back off to a boundary.
    while source.len() < MAX_MARKDOWN_BYTES + 64 * 1024 {
        source.push_str("日本語の段落です。\n");
    }
    let result = render_markdown(&source, false);
    assert!(
        result.html.contains("<p class=\"qmdv-truncated\">"),
        "banner missing"
    );
    assert!(result.html.contains("先頭 4 MiB"), "banner text missing");
    assert!(result.html.len() < MAX_MARKDOWN_BYTES * 3);
    assert_eq!(result.toc.len(), 1);
}

#[test]
fn asset_origin_links_are_not_navigable() {
    let rendered = html(
        "[a](https://appassets.androidplatform.net/assets/x.md)\n\n\
         [b](https://user@appassets.androidplatform.net:443/assets/y)\n\n\
         [c](https://example.com/)\n",
    );
    assert!(
        !rendered.contains("href=\"https://appassets.androidplatform.net"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("href=\"https://user@appassets"),
        "{rendered}"
    );
    assert!(rendered.contains("qmdv-link-blocked"), "{rendered}");
    assert!(
        rendered.contains("href=\"https://example.com/\""),
        "{rendered}"
    );
}

#[test]
fn markdown_and_binary_sniffing() {
    for name in ["README.md", "a.MD", "doc.markdown", "note.mdx", "x.mkd"] {
        assert!(is_markdown_filename(name), "{name}");
    }
    for name in ["README", "main.rs", "a.md.bak", ".md", ""] {
        assert!(!is_markdown_filename(name), "{name}");
    }
    assert!(is_binary_bytes(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"));
    assert!(!is_binary_bytes("日本語のテキスト\n".as_bytes()));
    assert!(!is_binary_bytes(b"plain ascii\nline two\n"));
    assert!(!is_binary_bytes(b""));
}

#[test]
fn json_bridge_shape_is_stable() {
    let json = render_markdown_json("# Hi\n\ntext\n", false);
    let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert!(
        value["html"]
            .as_str()
            .is_some_and(|html| html.contains("<h1"))
    );
    let toc = value["toc"].as_array().expect("toc array");
    assert_eq!(toc.len(), 1);
    assert_eq!(toc[0]["level"], 1);
    assert_eq!(toc[0]["slug"], "hi");
    assert_eq!(toc[0]["text"], "Hi");
}

#[test]
fn page_loads_bundled_assets_only_when_the_document_needs_them() {
    let page = html("text");
    assert!(!page.contains("katex/katex.min.css"), "{page}");
    assert!(!page.contains("katex/katex.min.js"), "{page}");
    assert!(!page.contains("mermaid/mermaid.min.js"), "{page}");
    assert!(page.contains("default-src 'none'"));
    assert!(page.contains("connect-src 'none'"));
    assert!(page.contains("data-theme=\"light\""));
    assert!(
        render_markdown("x", true)
            .html
            .contains("data-theme=\"dark\"")
    );

    let math = html("Euler: $e^{i\\pi} + 1 = 0$\n");
    assert!(math.contains("katex/katex.min.css"), "{math}");
    assert!(math.contains("katex/katex.min.js"), "{math}");
    assert!(!math.contains("mermaid/mermaid.min.js"), "{math}");

    let mermaid = html("```mermaid\nflowchart TD\n  A --> B\n```\n");
    assert!(mermaid.contains("mermaid/mermaid.min.js"), "{mermaid}");
    assert!(!mermaid.contains("katex/katex.min.css"), "{mermaid}");
    assert!(!mermaid.contains("katex/katex.min.js"), "{mermaid}");

    let code = render_code("fn main() {}\n", "main.rs", false);
    assert!(!code.contains("katex/katex.min"), "{code}");
    assert!(!code.contains("mermaid/mermaid.min.js"), "{code}");
}

#[test]
fn render_result_reports_which_assets_are_needed() {
    let plain = render_markdown("plain text\n", false);
    assert!(!plain.has_code && !plain.has_math && !plain.has_mermaid);
    let all = render_markdown(
        "$x$\n\n```mermaid\nA --> B\n```\n\n```rust\nfn main() {}\n```\n",
        false,
    );
    assert!(all.has_math, "math feature missing");
    assert!(all.has_mermaid, "mermaid feature missing");
    assert!(all.has_code, "code feature missing");

    // The JSON bridge exposes the same flags (Kotlin ignores unknown keys).
    let json = render_markdown_json("$x$\n", false);
    let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(value["has_math"], true);
    assert_eq!(value["has_mermaid"], false);
    assert_eq!(value["has_code"], false);
}

#[test]
fn mobile_theme_and_word_wrap_hooks_are_present() {
    let page = html("text");
    assert!(page.contains("data-wrap=\"0\""), "{page}");
    assert!(page.contains("qmdvSetWordWrap"), "{page}");
    assert!(page.contains("qmdvCurrentHeading"), "{page}");
    assert!(page.contains("qmdvApplyTheme"), "{page}");
    assert!(page.contains("html[data-theme=\"amoled\"]"), "{page}");
    assert!(
        page.contains("html[data-wrap=\"1\"] pre.qmdv-code code"),
        "{page}"
    );
    assert!(page.contains("scroll-margin-top: 44px"), "{page}");
    assert!(page.contains("qmdv-chapter"), "{page}");
    assert!(page.contains("qmdvSetChapterBadge"), "{page}");
}

#[test]
fn soft_breaks_render_toggleable_markup_and_hooks() {
    let rendered = body("line one\nline two\n");
    assert!(
        rendered
            .contains(">line one</span><br class=\"qmdv-sb\"><span class=\"qmdv-sb-sp\"> </span>")
            && rendered.contains(">line two</span></p>"),
        "{rendered}"
    );
    assert!(!rendered.contains("line one\nline two"), "{rendered}");

    let page = html("line one\nline two\n");
    assert!(
        page.contains("<html lang=\"ja\" data-theme=\"light\" data-wrap=\"0\" data-breaks=\"0\""),
        "{page}"
    );
    assert!(
        page.contains("html[data-breaks=\"0\"] br.qmdv-sb { display: none; }"),
        "{page}"
    );
    assert!(
        page.contains("html[data-breaks=\"1\"] br.qmdv-sb { display: inline; }"),
        "{page}"
    );
    assert!(
        page.contains("html[data-breaks=\"1\"] span.qmdv-sb-sp { display: none; }"),
        "{page}"
    );
    assert!(
        page.contains("window.qmdvSetHardBreaks = function"),
        "{page}"
    );
    assert!(!page.contains("\nline two"), "{page}");
}

#[test]
fn page_width_modes_and_hook_are_emitted() {
    let page = html("text");
    assert!(page.contains("data-page-width=\"auto\""), "{page}");
    assert!(
        page.contains("window.qmdvSetPageWidth = function"),
        "{page}"
    );
    for needle in [
        "html[data-page-width=\"auto\"] body { max-width: 100%; width: auto; min-width: 0; }",
        "html[data-page-width=\"readable\"] body:not(.qmdv-code-page) { max-width: 880px; width: auto; margin: 0 auto; }",
        "html[data-page-width=\"fixed\"] {",
        "overflow-x: auto;",
        "html[data-page-width=\"fixed\"] body:not(.qmdv-code-page) { width: 880px; min-width: 880px; max-width: none; }",
        "body.qmdv-code-page { width: auto; min-width: 0; max-width: 100%; }",
        "touch-action: pan-x pan-y;",
    ] {
        assert!(page.contains(needle), "missing {needle}: {page}");
    }
    let code = render_code("fn main() {}\n", "main.rs", false);
    assert!(code.contains("data-page-width=\"auto\""), "{code}");
    assert!(code.contains("qmdvSetPageWidth"), "{code}");
    assert!(code.contains("qmdvSetHardBreaks"), "{code}");
}

#[test]
fn fixed_and_readable_page_width_do_not_widen_code_pages() {
    let code = render_code("fn main() {}\n", "main.rs", false);
    assert!(code.contains("<body class=\"qmdv-code-page\">"), "{code}");
    // The 880px fixed/readable rules must be scoped to Markdown pages, and
    // code pages must explicitly stay viewport-sized so wrapped lines and
    // the header copy button remain visible on a phone.
    assert!(
        code.contains(
            "html[data-page-width=\"fixed\"] body:not(.qmdv-code-page) { width: 880px; min-width: 880px; max-width: none; }"
        ),
        "{code}"
    );
    assert!(
        code.contains(
            "html[data-page-width=\"readable\"] body:not(.qmdv-code-page) { max-width: 880px; width: auto; margin: 0 auto; }"
        ),
        "{code}"
    );
    assert!(
        code.contains("body.qmdv-code-page { width: auto; min-width: 0; max-width: 100%; }"),
        "{code}"
    );
    for unscoped in [
        "html[data-page-width=\"fixed\"] body { width: 880px;",
        "html[data-page-width=\"readable\"] body { max-width: 880px;",
    ] {
        assert!(
            !code.contains(unscoped),
            "unscoped page-width rule widens code pages: {unscoped}"
        );
    }
    // Word wrap still wraps on screen-width code pages.
    assert!(
        code.contains("html[data-wrap=\"1\"] pre.qmdv-code code,"),
        "{code}"
    );
    assert!(
        code.contains("html[data-wrap=\"1\"] .qmdv-code-file .lc { min-width: 0; }"),
        "{code}"
    );
}

#[test]
fn mermaid_pages_bundle_the_lightbox_and_its_controls() {
    // Plain documents still get the (inert) lightbox script but never the
    // 5.5 MB Mermaid bundle.
    let plain = html("plain text\n");
    assert!(!plain.contains("mermaid/mermaid.min.js"), "{plain}");
    assert!(plain.contains("qmdv-lightbox"), "{plain}");

    let page = html("```mermaid\nflowchart TD\n  A --> B\n```\n");
    assert!(page.contains("mermaid/mermaid.min.js"), "{page}");
    assert!(page.contains(".qmdv-lightbox"), "{page}");
    assert!(page.contains("pointerdown"), "{page}");
    assert!(page.contains("pointermove"), "{page}");
    assert!(page.contains("Escape"), "{page}");
    assert!(page.contains("data-action=\"close\""), "{page}");
    assert!(page.contains("data-action=\"reset\""), "{page}");
    assert!(page.contains("data-action=\"zoom-in\""), "{page}");
    assert!(page.contains("data-action=\"zoom-out\""), "{page}");
    assert!(page.contains("QMDV_MIN_SCALE = 0.5"), "{page}");
    assert!(page.contains("QMDV_MAX_SCALE = 5"), "{page}");
    assert!(page.contains("document.body.style.overflow"), "{page}");
    assert!(page.contains("bindDiagramLightbox"), "{page}");
    // No CDN: the lightbox only uses the bundled Mermaid script.
    assert!(!page.contains("cdn.jsdelivr.net"), "{page}");
    // Long-press selection inside code must stay possible while the copy
    // control never captures a selection.
    assert!(page.contains("-webkit-user-select: text"), "{page}");
    // Wide tables keep the scroll fade and touch panning.
    assert!(page.contains("touch-action: pan-x pan-y"), "{page}");
}

#[test]
fn code_page_gutter_width_follows_the_line_count() {
    let page = render_code("a\nb\n", "x.txt", false);
    assert!(page.contains("--ln-ch: 1ch"), "{page}");
    let many = "line\n".repeat(120);
    let page = render_code(&many, "x.txt", false);
    assert!(page.contains("--ln-ch: 3ch"), "{page}");
}

#[test]
fn fixtures_render_without_losing_content() {
    let sample3 = html(include_str!("../../../../fixtures/sample3.md"));
    assert!(sample3.contains("markdown-alert-note"));
    assert!(sample3.contains("<table>"));
    assert!(sample3.contains("qmdv-footnote-ref"));

    let sample5 = html(include_str!("../../../../fixtures/sample5.md"));
    assert!(sample5.contains("qmdv-math-block"));
    assert!(sample5.contains("qmdv-math-inline"));

    let sample6 = html(include_str!("../../../../fixtures/sample6.md"));
    assert!(sample6.contains("class=\"mermaid qmdv-mermaid\""));
}

#[test]
fn light_theme_uses_the_unified_soft_palette() {
    let page = html("text");
    for needle in [
        "--bg: #f6f7f9;",
        "--fg: #24292f;",
        "--muted: #57606a;",
        "--border: #c8d0da;",
        "--link: #0969da;",
        "--code-bg: #eceff3;",
        "--table-header: #eceff3;",
        "--inline-code-bg: rgba(140, 149, 159, 0.22);",
    ] {
        assert!(
            page.contains(needle),
            "light palette missing {needle}: {page}"
        );
    }
    // Dark and AMOLED palettes stay intact and distinct.
    assert!(page.contains("html[data-theme=\"dark\"]"));
    assert!(page.contains("--bg: #0d1117;"));
    assert!(page.contains("html[data-theme=\"amoled\"]"));
    assert!(page.contains("--bg: #000000;"));
    assert!(
        !page.contains("--bg: #ffffff;"),
        "blinding white light bg returned"
    );
}

/// Strip tags and unescape the five entities emitted by `push_escaped` so
/// tests can compare the visible code text exactly.
fn strip_tags(fragment: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for ch in fragment.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn code_inner(page: &str) -> &str {
    let marker = "<pre class=\"qmdv-code\"";
    let start = page.find(marker).expect("code pre");
    let tag = page[start..].find("<code").expect("code tag") + start + "<code".len();
    let open_end = page[tag..].find('>').expect("code tag end") + tag + 1;
    let end = page[open_end..].find("</code></pre>").expect("code end") + open_end;
    &page[open_end..end]
}

#[test]
fn mixed_box_art_and_japanese_code_cells_align() {
    let diagram = "\
┌────────────┐    HTTP (TCP 8080)     ┌────────────┐
│ Smartphone │  ───────────────────▶  │ Router     │
│  - Browser │                        │  TCP 8080  │
└─────────┬──┘                        └──────┬─────┘
          ▼ 日本語 ×3 テスト → 完了
";
    let markdown = format!("```text\n{diagram}```\n");
    let rendered = body(&markdown);
    let inner = code_inner(&rendered);
    for symbol in ['┌', '─', '│', '▶', '▼', '→', '×'] {
        assert!(
            inner.contains(&format!("<span class=\"qmdv-cw1\">{symbol}</span>")),
            "1-cell span missing for {symbol}: {inner}"
        );
    }
    for ch in ['日', '本', '語', 'テ', 'ス', 'ト', '完', '了'] {
        assert!(
            inner.contains(&format!("<span class=\"qmdv-cw2\">{ch}</span>")),
            "2-cell span missing for {ch}: {inner}"
        );
    }
    assert_eq!(strip_tags(inner), diagram.trim_end_matches('\n'));

    // The standalone code viewer applies the same cell wrapping.
    let page = render_code(diagram, "diagram.txt", false);
    let viewer_start = page.find("<div class=\"qmdv-code-file-wrap\">").unwrap();
    let viewer_end = page.find("</div>\n</body>").unwrap_or(page.len());
    let viewer = &page[viewer_start..viewer_end];
    assert!(
        viewer.contains("<span class=\"qmdv-cw1\">┌</span>"),
        "{viewer}"
    );
    assert!(
        viewer.contains("<span class=\"qmdv-cw2\">日</span>"),
        "{viewer}"
    );
    assert!(!viewer.contains("<span class=\"qmdv-cw1\">A</span>"));
}

#[test]
fn pure_ascii_code_is_never_wrapped_in_cell_spans() {
    let markdown = "```text\nplain ascii line = 1;\n```\n";
    let rendered = body(markdown);
    let inner = code_inner(&rendered);
    assert_eq!(strip_tags(inner), "plain ascii line = 1;");
    assert!(!inner.contains("qmdv-cw"), "{inner}");
}

#[test]
fn highlighted_mixed_code_keeps_highlight_classes_inside_cell_spans() {
    let markdown = "```rust\nlet s = \"日本語▶\";\n```\n";
    let rendered = body(markdown);
    let inner = code_inner(&rendered);
    assert!(inner.contains("class=\"hl-"), "{inner}");
    assert!(
        inner.contains("<span class=\"qmdv-cw2\">日</span>"),
        "{inner}"
    );
    assert!(
        inner.contains("<span class=\"qmdv-cw1\">▶</span>"),
        "{inner}"
    );
    assert!(
        strip_tags(inner).contains("let s = \"日本語▶\";"),
        "{inner}"
    );
}

#[test]
fn short_mixed_japanese_code_keeps_cell_alignment() {
    let markdown = "```text\nlet 日本 = 1;\n```\n";
    let rendered = body(markdown);
    let inner = code_inner(&rendered);
    assert!(
        inner.contains("<span class=\"qmdv-cw2\">日</span>"),
        "{inner}"
    );
    assert!(
        inner.contains("<span class=\"qmdv-cw2\">本</span>"),
        "{inner}"
    );
}

#[test]
fn large_japanese_code_does_not_explode_cell_spans() {
    // 100 KiB of Japanese code: must stay plain escaped text, not one span
    // per character (which used to create hundreds of thousands of DOM nodes).
    let pure_line = "日本語のコード行です。これはテストです。あいうえおかきくけこ\n";
    let pure_source = pure_line.repeat(100 * 1024 / pure_line.len() + 1);
    assert!(pure_source.len() >= 100 * 1024);
    let rendered = body(&format!("```text\n{pure_source}```\n"));
    let inner = code_inner(&rendered);
    assert!(
        !inner.contains("qmdv-cw"),
        "plain Japanese block must not emit cell spans"
    );
    assert!(strip_tags(inner).contains("日本語のコード行です。"));

    // 100 KiB of mixed Japanese + ASCII exceeds the short-mixed threshold:
    // no cell spans either (alignment is only worth it for short snippets).
    let mixed_line = "const 日本語 = 123; // テスト行です\n";
    let mixed_source = mixed_line.repeat(100 * 1024 / mixed_line.len() + 1);
    assert!(mixed_source.len() >= 100 * 1024);
    let rendered = body(&format!("```text\n{mixed_source}```\n"));
    assert_eq!(rendered.matches("<span class=\"qmdv-cw").count(), 0);

    let standalone = render_code(&mixed_source, "large.ja.txt", false);
    assert_eq!(standalone.matches("<span class=\"qmdv-cw").count(), 0);
}

#[test]
fn cell_alignment_spans_have_a_hard_page_budget() {
    let diagram = "┌─日本語─▶─┐\n".repeat(30_000);
    let rendered = render_markdown(&format!("```text\n{diagram}```\n"), false).html;
    let spans = rendered.matches("<span class=\"qmdv-cw").count();
    assert!(spans > 0, "AA diagram should still use cell spans");
    assert_eq!(
        spans, MAX_CELL_ALIGN_SPANS,
        "page cell-span budget must cap emitted spans"
    );
    // Fallback after the cap is still escaped plain text (content intact).
    assert!(rendered.contains("┌─日本語─▶─┐"));

    let standalone = render_code(&diagram, "diagram.txt", false);
    assert_eq!(
        standalone.matches("<span class=\"qmdv-cw").count(),
        MAX_CELL_ALIGN_SPANS
    );
}

#[test]
fn cell_alignment_budget_is_cumulative_across_code_blocks() {
    // Each block on its own stays under the budget, but many blocks
    // together must still share the single page-wide MAX_CELL_ALIGN_SPANS
    // budget. Resetting the counter per block used to emit one budget per
    // fence, multiplying the DOM nodes.
    let block = "┌─日本語─▶─┐\n".repeat(400);
    assert!(block.matches(|ch: char| !ch.is_ascii()).count() < MAX_CELL_ALIGN_SPANS / 2);
    let markdown = format!("```text\n{block}```\n").repeat(12);
    let rendered = render_markdown(&markdown, false).html;
    let spans = rendered.matches("<span class=\"qmdv-cw").count();
    assert!(spans > 0, "AA diagram blocks should use cell spans");
    assert_eq!(
        spans, MAX_CELL_ALIGN_SPANS,
        "code blocks must share one page-wide cell-span budget"
    );
    // Content after the budget is still present as escaped plain text.
    assert!(rendered.contains("┌─日本語─▶─┐"));
}

#[test]
fn wrap_and_scroll_modes_style_code_tables_and_mermaid() {
    let page = html("| a | b |\n|---|---|\n| 1 | 2 |\n");
    // Default remains horizontal scroll (`data-wrap="0"`).
    assert!(
        page.contains("<html lang=\"ja\" data-theme=\"light\" data-wrap=\"0\""),
        "{page}"
    );
    assert!(
        page.contains("html[data-wrap=\"0\"] .qmdv-table-wrap"),
        "{page}"
    );
    assert!(page.contains("width: max-content;"), "{page}");
    assert!(page.contains("min-width: 100%;"), "{page}");
    assert!(
        page.contains("html[data-wrap=\"0\"] th,\nhtml[data-wrap=\"0\"] td"),
        "{page}"
    );
    assert!(page.contains("white-space: nowrap;"), "{page}");
    assert!(page.contains("overflow-wrap: normal;"), "{page}");
    assert!(page.contains("html[data-wrap=\"1\"] table"), "{page}");
    assert!(page.contains("table-layout: auto;"), "{page}");
    assert!(
        page.contains("html[data-wrap=\"1\"] th,\nhtml[data-wrap=\"1\"] td"),
        "{page}"
    );
    assert!(page.contains("word-break: break-word;"), "{page}");
    assert!(
        page.contains("html[data-wrap=\"0\"] pre.qmdv-code"),
        "{page}"
    );
    assert!(
        page.contains("-webkit-overflow-scrolling: touch;"),
        "{page}"
    );
    assert!(page.contains("white-space: pre;"), "{page}");

    let mermaid = html("```mermaid\nflowchart TD\n  A --> B\n```\n");
    assert!(
        mermaid.contains("class=\"mermaid qmdv-mermaid\""),
        "{mermaid}"
    );
    assert!(
        mermaid.contains(".qmdv-mermaid {\n    overflow-x: auto;"),
        "{mermaid}"
    );
    assert!(
        mermaid.contains("html[data-wrap=\"0\"] .qmdv-mermaid svg"),
        "{mermaid}"
    );
    assert!(mermaid.contains("fitMermaidSvg"), "{mermaid}");
}

#[test]
fn task_lists_use_flex_checkbox_layout_and_keep_mixed_bullets() {
    let rendered = body("- [x] done\n- [ ] todo\n- plain\n  - [x] nested\n");
    assert!(rendered.contains("contains-task-list"), "{rendered}");
    assert!(
        rendered.contains(
            "class=\"task-list-item-checkbox qmdv-task-cb\" data-task-offset=\"3\" checked>"
        ),
        "{rendered}"
    );
    assert!(
        rendered
            .contains("class=\"task-list-item-checkbox qmdv-task-cb\" data-task-offset=\"14\">"),
        "{rendered}"
    );
    assert!(
        rendered.contains("<li data-src-start=\"") && rendered.contains(">plain</p>"),
        "non-task sibling lost its normal li: {rendered}"
    );
    // Task items inside `<details>` keep their real offset from qmdv-core.
    let html_task = body("<details open>\n<summary>s</summary>\n\n- [x] inner\n\n</details>\n");
    assert!(
        html_task.contains(
            "class=\"task-list-item-checkbox qmdv-task-cb\" data-task-offset=\"40\" checked>"
        ),
        "details task should preserve mapped offset: {html_task}"
    );
    let page = html("- [ ] task\n");
    assert!(page.contains("li.task-list-item {\n    display: flex;\n    align-items: flex-start;\n    gap: 0.55em;\n    list-style: none;\n    margin-left: -1.4em;\n}"), "{page}");
    assert!(
        page.contains(".task-body {\n    flex: 1;\n    min-width: 0;\n}"),
        "{page}"
    );
    assert!(page.contains("width: 1.05em;"), "{page}");
    assert!(page.contains("accent-color: var(--link);"), "{page}");
    assert!(
        page.contains(".task-body > p:first-child { margin-top: 0; }"),
        "{page}"
    );
    assert!(
        page.contains(".task-body > p:last-child { margin-bottom: 0; }"),
        "{page}"
    );
    assert!(
        !page.contains("ul.contains-task-list, ol.contains-task-list { list-style: none;"),
        "mixed lists must keep bullets on non-task items: {page}"
    );
}

#[test]
fn details_have_an_explicit_disclosure_triangle() {
    let page = html("<details>\n<summary>More</summary>\n\nbody\n\n</details>\n");
    assert!(page.contains("summary::before"), "{page}");
    assert!(
        page.contains("details[open] > summary::before { transform: rotate(90deg); }"),
        "{page}"
    );
    assert!(
        page.contains("summary::-webkit-details-marker { display: none; }"),
        "{page}"
    );
}

#[test]
fn footnote_backref_is_inline_in_the_last_paragraph() {
    let rendered = body("text[^note]\n\n[^note]: the definition\n");
    let needle = "the definition<a class=\"qmdv-footnote-backref\" href=\"#fnref-1\">↩</a></p>";
    assert!(rendered.contains(needle), "{rendered}");
    assert!(
        !rendered.contains("</p>\n<a class=\"qmdv-footnote-backref\""),
        "{rendered}"
    );
}

#[test]
fn duplicate_footnote_references_get_unique_backref_ids() {
    let rendered = html("a[^n] b[^n] c[^n]\n\n[^n]: def\n");
    assert!(rendered.contains("id=\"fnref-1\""), "{rendered}");
    assert!(rendered.contains("id=\"fnref-1-2\""), "{rendered}");
    assert!(rendered.contains("id=\"fnref-1-3\""), "{rendered}");
    assert_eq!(
        html("a[^n] b[^n]\n\n[^n]: def\n")
            .matches("id=\"fnref-1\"")
            .count(),
        1
    );
    // Every id attribute in the rendered page is unique.
    let mut ids = Vec::new();
    for piece in rendered.split("id=\"").skip(1) {
        ids.push(piece.split('"').next().unwrap_or(""));
    }
    ids.sort_unstable();
    let before = ids.len();
    ids.dedup();
    assert_eq!(before, ids.len(), "duplicate DOM ids: {ids:?}");
}

#[test]
fn inline_math_is_inline_and_hides_raw_tex_until_rendered() {
    let page = html("Euler $e^{i\\pi}$\n");
    assert!(
        page.contains(
            ".qmdv-math-inline {\n    display: inline;\n    vertical-align: baseline;\n}"
        ),
        "{page}"
    );
    assert!(
        page.contains(".qmdv-math-inline:not([data-katex])"),
        "{page}"
    );
    assert!(
        page.contains(".qmdv-math-inline[data-katex=\"error\"]"),
        "{page}"
    );
    assert!(page.contains("throwOnError: true"), "{page}");
    assert!(!page.contains("display: inline-block;\n    max-width: 100%;\n    overflow-x: auto;\n    vertical-align: middle;"), "{page}");
}

#[test]
fn list_paragraphs_keep_tight_spacing_and_blockquotes_drop_outer_margins() {
    let page = html("- one\n- two\n\n> quote\n");
    assert!(page.contains("li > p { margin-bottom: 6px; }"), "{page}");
    assert!(
        page.contains("blockquote > :first-child { margin-top: 0; }"),
        "{page}"
    );
    assert!(
        page.contains("blockquote > :last-child { margin-bottom: 0; }"),
        "{page}"
    );
}

#[test]
fn monospace_stack_includes_cjk_mono_fallback() {
    let page = html("`x`\n\n```\ncode\n```\n");
    assert!(page.contains("\"Noto Sans Mono CJK JP\""), "{page}");
    assert!(page.contains("qmdv-cw1"), "{page}");
    assert!(page.contains("qmdv-cw2"), "{page}");
}

#[test]
fn task_checkbox_edit_hooks_and_revert_function_are_present() {
    let page = html("- [ ] first\n- [x] second\n");
    assert!(page.contains("QmdvAndroid.toggleTask"), "{page}");
    assert!(page.contains("window.qmdvRevertTask = function"), "{page}");
    assert!(page.contains("data-task-offset=\"3\""), "{page}");
    assert!(
        page.contains(".qmdv-task-cb { cursor: pointer; }"),
        "{page}"
    );
}

#[test]
fn tab_width_expands_tabs_in_code_pages_and_markdown_fences() {
    let src = "\tlet x = 1;\n";
    let page2 = super::render_code_with_tab_width(src, "a.rs", false, 2);
    let page4 = super::render_code_with_tab_width(src, "a.rs", false, 4);
    let page8 = super::render_code_with_tab_width(src, "a.rs", false, 8);
    let page0 = super::render_code_with_tab_width(src, "a.rs", false, 0);
    assert!(page2.contains("--tab-size:2"), "{page2}");
    assert!(page8.contains("--tab-size:8"), "{page8}");
    let first_code_line = |p: &str| {
        let start = p.find("<span class=\"lc\">").expect("lc") + "<span class=\"lc\">".len();
        let end = p[start..].find("</span></span>").expect("lc end") + start;
        strip_tags(&p[start..end])
    };
    assert_eq!(first_code_line(&page2), "  let x = 1;");
    assert_eq!(first_code_line(&page4), "    let x = 1;");
    assert_eq!(first_code_line(&page8), "        let x = 1;");
    assert_eq!(first_code_line(&page0), "    let x = 1;");

    let md = "```text\n\t日本語\t┌\n```\n";
    let md2 = super::render_markdown_with_tab_width(md, false, 2).html;
    let md8 = super::render_markdown_with_tab_width(md, false, 8).html;
    let inner2 = code_inner(&md2);
    let inner8 = code_inner(&md8);
    assert!(inner2.starts_with("  <span class=\"qmdv-cw2\">日</span>"));
    assert!(inner8.starts_with("        <span class=\"qmdv-cw2\">日</span>"));
    assert!(strip_tags(inner2).starts_with("  日本語  ┌"));
    assert!(strip_tags(inner8).starts_with("        日本語  ┌"));
}

#[test]
fn search_engine_js_exposes_options_and_safety_guards() {
    let page = html("Hello world\n");
    for needle in [
        "window.qmdvFind = function",
        "window.qmdvFindNext = function",
        "window.qmdvFindPrev = function",
        "window.qmdvFindClear = function",
        "QMDV_MAX_FIND_HITS = 5000",
        "caseSensitive",
        "wholeWord",
        "useRegex",
        "mLen === 0",
        "mark.qmdv-find-hit",
        "mark.qmdv-find-hit.is-active",
    ] {
        assert!(page.contains(needle), "missing {needle}");
    }
}

#[test]
fn raw_source_copy_attributes_and_js_hook_are_emitted() {
    let md = "## Title\n\nHello **bold** and `code` and [link](https://example.com)\n\n---\n";
    let page = html(md);
    assert!(page.contains("QmdvAndroid.extractSourceSlice"), "{page}");
    assert!(
        page.contains("document.addEventListener(\"copy\""),
        "{page}"
    );
    // Heading outer range covers `## Title` (0..8), inner range covers `Title` (3..8).
    assert!(
        page.contains("data-src-start=\"0\" data-src-end=\"8\" data-src-inner-start=\"3\" data-src-inner-end=\"8\""),
        "{page}"
    );
    // Formatted inlines include outer & inner source byte ranges.
    assert!(
        page.contains("<strong data-src-start=\"16\" data-src-end=\"24\" data-src-inner-start=\"18\" data-src-inner-end=\"22\">bold</strong>"),
        "{page}"
    );
    assert!(
        page.contains("<code data-src-start=\"29\" data-src-end=\"35\" data-src-inner-start=\"30\" data-src-inner-end=\"34\">code</code>"),
        "{page}"
    );
    assert!(
        page.contains("data-src-start=\"40\" data-src-end=\"67\""),
        "{page}"
    );
    // Horizontal rule carries its source range too.
    assert!(page.contains("<hr data-src-start=\"69\""), "{page}");
}

#[test]
fn source_copy_guards_against_ancestor_interpolation() {
    let page = html("Hello **bold**\n\n| A | B |\n|---|---|\n| 1 | 2 |\n");
    for needle in [
        "function isInCodeOrTable(node)",
        "function canInterpolateTextInElement(textNode, el)",
        "if (textNode.parentElement !== el) { return false; }",
        "if (!el.childNodes || el.childNodes.length !== 1) { return false; }",
        "if (isInCodeOrTable(textNode)) { return false; }",
        "if (!canInterpolateTextInElement(node, el)) {",
        "if (spanLen !== totalBytes) {",
        "if (!el || !isAtBoundaryOf(range, el, isStart)) { return null; }",
    ] {
        assert!(page.contains(needle), "missing {needle}");
    }
    assert!(
        !page.contains("Math.floor((prefixBytes * spanLen) / totalBytes)"),
        "approximate linear interpolation must be removed"
    );
}

#[test]
fn search_engine_avoids_lowercase_drift_and_rejects_redos_regex() {
    let page = html("İabc test\n");
    for needle in [
        "QMDV_MAX_REGEX_LENGTH = 256",
        "function escapeRegExp(str)",
        "function readQuantifier(pattern, pos)",
        "function hasNestedQuantifier(pattern)",
        "if (query.length > QMDV_MAX_REGEX_LENGTH)",
        "if (hasNestedQuantifier(query))",
        "new RegExp(escapeRegExp(query), \"gi\")",
    ] {
        assert!(page.contains(needle), "missing {needle}");
    }
    assert!(
        !page.contains("text.toLowerCase()"),
        "lowercase index reuse must not exist in findMatchesInText"
    );
}

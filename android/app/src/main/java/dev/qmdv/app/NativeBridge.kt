package dev.qmdv.app

/**
 * Thin JNI wrapper around the Rust `qmdv-android` crate.
 *
 * The library is loaded once; if it is missing (for example a host-only build)
 * [available] is `false` and callers fall back to a plain text page instead of
 * crashing.
 */
object NativeBridge {

    val available: Boolean = try {
        System.loadLibrary("qmdv_android")
        true
    } catch (_: Throwable) {
        false
    }

    /**
     * Renders Markdown and returns `{"html":"…","toc":[{"level":1,"text":"…","slug":"…"}]}`.
     */
    external fun renderMarkdownJson(markdown: String, dark: Boolean): String

    /** Renders a source file as a line-numbered, syntax-highlighted HTML page. */
    external fun renderCodeHtml(source: String, filename: String, dark: Boolean): String

    /** Version string reported in the about dialog. */
    external fun version(): String
}

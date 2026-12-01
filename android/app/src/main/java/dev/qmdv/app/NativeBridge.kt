package dev.qmdv.app

/**
 * Thin JNI wrapper around the Rust `qmdv-android` crate.
 *
 * The library is loaded once; if it is missing (for example a host-only build)
 * [available] is `false` and callers fall back to a plain text page instead of
 * crashing. Every entry point is also wrapped so a pending Java exception or a
 * `null` return from the native side cannot take the app down: callers use the
 * `runCatching`-style helpers below and may always receive `null`.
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
    external fun renderMarkdownJson(markdown: String, dark: Boolean): String?

    /** Renders a source file as a line-numbered, syntax-highlighted HTML page. */
    external fun renderCodeHtml(source: String, filename: String, dark: Boolean): String?

    /** Version string reported in the about dialog. */
    external fun version(): String?

    /**
     * Safe Markdown render: `null` when the library is unavailable, the call
     * throws, or the native side returns `null`/empty output.
     */
    fun renderMarkdownJsonOrNull(markdown: String, dark: Boolean): String? {
        if (!available) {
            return null
        }
        return try {
            val json = renderMarkdownJson(markdown, dark)
            json?.takeIf { it.isNotEmpty() }
        } catch (_: Throwable) {
            null
        }
    }

    /** Safe code render: `null` when the page could not be produced. */
    fun renderCodeHtmlOrNull(source: String, filename: String, dark: Boolean): String? {
        if (!available) {
            return null
        }
        return try {
            val html = renderCodeHtml(source, filename, dark)
            html?.takeIf { it.isNotEmpty() }
        } catch (_: Throwable) {
            null
        }
    }

    /** Safe version lookup used by the about dialog. */
    fun versionOrNull(): String? {
        if (!available) {
            return null
        }
        return try {
            version()?.takeIf { it.isNotBlank() }
        } catch (_: Throwable) {
            null
        }
    }
}

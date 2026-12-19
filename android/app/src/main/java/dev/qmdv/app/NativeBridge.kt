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

    /** Renders Markdown using an explicit [tabWidth] for code blocks. */
    external fun renderMarkdownJsonWithTabWidth(
        markdown: String,
        dark: Boolean,
        tabWidth: Int
    ): String?

    /** Renders a source file as a line-numbered, syntax-highlighted HTML page. */
    external fun renderCodeHtml(source: String, filename: String, dark: Boolean): String?

    /** Renders a source file using an explicit [tabWidth] for tab expansion. */
    external fun renderCodeHtmlWithTabWidth(
        source: String,
        filename: String,
        dark: Boolean,
        tabWidth: Int
    ): String?

    /**
     * Toggles a GFM task checkbox inside [rawBytes] at [byteOffset] (UTF-8
     * offset relative to the decoded text without a leading BOM). Returns
     * `null` when the offset no longer points at `[ ]`, `[x]`, or `[X]`.
     */
    external fun toggleTaskCheckbox(
        rawBytes: ByteArray,
        byteOffset: Int,
        checked: Boolean
    ): ByteArray?

    /** Version string reported in the about dialog. */
    external fun version(): String?

    /**
     * Safe Markdown render: `null` when the library is unavailable, the call
     * throws, or the native side returns `null`/empty output.
     */
    fun renderMarkdownJsonOrNull(
        markdown: String,
        dark: Boolean,
        tabWidth: Int = DEFAULT_TAB_WIDTH
    ): String? {
        if (!available) {
            return null
        }
        val width = sanitizeTabWidth(tabWidth)
        return try {
            val json = if (width == DEFAULT_TAB_WIDTH) {
                renderMarkdownJson(markdown, dark)
            } else {
                try {
                    renderMarkdownJsonWithTabWidth(markdown, dark, width)
                } catch (_: UnsatisfiedLinkError) {
                    renderMarkdownJson(markdown, dark)
                }
            }
            json?.takeIf { it.isNotEmpty() }
        } catch (_: Throwable) {
            null
        }
    }

    /** Safe code render: `null` when the page could not be produced. */
    fun renderCodeHtmlOrNull(
        source: String,
        filename: String,
        dark: Boolean,
        tabWidth: Int = DEFAULT_TAB_WIDTH
    ): String? {
        if (!available) {
            return null
        }
        val width = sanitizeTabWidth(tabWidth)
        return try {
            val html = if (width == DEFAULT_TAB_WIDTH) {
                renderCodeHtml(source, filename, dark)
            } else {
                try {
                    renderCodeHtmlWithTabWidth(source, filename, dark, width)
                } catch (_: UnsatisfiedLinkError) {
                    renderCodeHtml(source, filename, dark)
                }
            }
            html?.takeIf { it.isNotEmpty() }
        } catch (_: Throwable) {
            null
        }
    }

    /**
     * Toggle a task checkbox byte in [rawBytes], preferring the shared Rust
     * JNI implementation and falling back to an identical pure-Kotlin check
     * only when the native symbol is unavailable (e.g. JVM unit tests).
     *
     * A `null` return from JNI means validation failed (e.g. external edit
     * shifted the marker) and is propagated without falling back.
     */
    fun toggleTaskCheckboxBytesOrNull(
        rawBytes: ByteArray,
        byteOffset: Int,
        checked: Boolean
    ): ByteArray? {
        if (!available) {
            return toggleTaskCheckboxBytesFallback(rawBytes, byteOffset, checked)
        }
        return try {
            toggleTaskCheckbox(rawBytes, byteOffset, checked)
        } catch (_: UnsatisfiedLinkError) {
            toggleTaskCheckboxBytesFallback(rawBytes, byteOffset, checked)
        } catch (_: Throwable) {
            null
        }
    }

    /**
     * Pure-Kotlin mirror of `qmdv_core::toggle_task_checkbox_bytes`.
     * Preserves any leading UTF-8 BOM, CRLF/LF endings, and all other bytes.
     */
    internal fun toggleTaskCheckboxBytesFallback(
        raw: ByteArray,
        byteOffset: Int,
        checked: Boolean
    ): ByteArray? {
        if (byteOffset < 0) {
            return null
        }
        val bomLen = if (
            raw.size >= 3 &&
            raw[0] == 0xEF.toByte() &&
            raw[1] == 0xBB.toByte() &&
            raw[2] == 0xBF.toByte()
        ) {
            3
        } else {
            0
        }
        val centerLong = bomLen.toLong() + byteOffset.toLong()
        if (centerLong < 1L || centerLong + 1L >= raw.size.toLong()) {
            return null
        }
        val center = centerLong.toInt()
        if (raw[center - 1] != '['.code.toByte() || raw[center + 1] != ']'.code.toByte()) {
            return null
        }
        val middle = raw[center]
        if (middle != ' '.code.toByte() && middle != 'x'.code.toByte() && middle != 'X'.code.toByte()) {
            return null
        }
        val out = raw.copyOf()
        out[center] = (if (checked) 'x' else ' ').code.toByte()
        return out
    }

    const val DEFAULT_TAB_WIDTH = 4

    internal fun sanitizeTabWidth(width: Int): Int = when {
        width <= 0 -> DEFAULT_TAB_WIDTH
        width > 16 -> 16
        else -> width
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

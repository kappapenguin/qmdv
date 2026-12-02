package dev.qmdv.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The safe wrappers must never throw, even when the JNI library is missing
 * (plain JVM unit tests) or a call fails on device.
 */
class NativeBridgeTest {

    @Test
    fun safeWrappersNeverThrowWithoutTheNativeLibrary() {
        val json = NativeBridge.renderMarkdownJsonOrNull("# Title\n\nhello", false)
        val code = NativeBridge.renderCodeHtmlOrNull("fn main() {}\n", "main.rs", true)
        val version = NativeBridge.versionOrNull()
        if (NativeBridge.available) {
            // On a host JVM the library is normally absent; when a desktop
            // build of the .so happens to be present the calls must succeed.
            assertTrue(json == null || json.contains("html"))
            assertTrue(code == null || code.contains("qmdv"))
            assertTrue(version == null || version.isNotBlank())
        } else {
            assertNull(json)
            assertNull(code)
            assertNull(version)
        }
    }

    @Test
    fun emptyInputsAreHandledConsistently() {
        // Empty Markdown must not crash the bridge; a missing library yields
        // null and a present one yields a JSON object.
        val json = NativeBridge.renderMarkdownJsonOrNull("", false)
        if (!NativeBridge.available) {
            assertNull(json)
        } else {
            assertEquals(true, json != null && json.contains("html"))
        }
    }
}

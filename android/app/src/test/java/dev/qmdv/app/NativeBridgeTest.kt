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

    @Test
    fun toggleTaskCheckboxFallbackPreservesBomCrlfAndRejectsDrift() {
        val plain = "- [ ] 日本語\r\n- [X] done\r\n".toByteArray(Charsets.UTF_8)
        val checked = NativeBridge.toggleTaskCheckboxBytesFallback(plain, 3, true)
        assertEquals("- [x] 日本語\r\n- [X] done\r\n", checked?.toString(Charsets.UTF_8))

        val unchecked = NativeBridge.toggleTaskCheckboxBytesFallback(checked!!, 3, false)
        assertEquals("- [ ] 日本語\r\n- [X] done\r\n", unchecked?.toString(Charsets.UTF_8))

        val bom = byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()) + plain
        val bomUpdated = NativeBridge.toggleTaskCheckboxBytesFallback(bom, 3, true)!!
        assertEquals(0xEF.toByte(), bomUpdated[0])
        assertEquals(0xBB.toByte(), bomUpdated[1])
        assertEquals(0xBF.toByte(), bomUpdated[2])
        assertEquals(
            "- [x] 日本語\r\n- [X] done\r\n",
            String(bomUpdated, 3, bomUpdated.size - 3, Charsets.UTF_8)
        )

        // Shifted / non-marker offsets must return null without mutating anything.
        assertNull(NativeBridge.toggleTaskCheckboxBytesFallback(plain, 0, true))
        assertNull(NativeBridge.toggleTaskCheckboxBytesFallback(plain, -1, true))
        assertNull(NativeBridge.toggleTaskCheckboxBytesFallback(plain, 999, true))
    }

    @Test
    fun sanitizeTabWidthClampsAndDefaults() {
        assertEquals(4, NativeBridge.sanitizeTabWidth(0))
        assertEquals(4, NativeBridge.sanitizeTabWidth(-2))
        assertEquals(2, NativeBridge.sanitizeTabWidth(2))
        assertEquals(8, NativeBridge.sanitizeTabWidth(8))
        assertEquals(16, NativeBridge.sanitizeTabWidth(64))
    }
}

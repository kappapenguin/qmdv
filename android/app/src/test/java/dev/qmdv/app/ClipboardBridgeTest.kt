package dev.qmdv.app

import android.content.ClipboardManager
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The WebView-facing clipboard bridge, exercised on the JVM via Robolectric. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class ClipboardBridgeTest {

    private fun clipboard(): ClipboardManager {
        val context = ApplicationProvider.getApplicationContext<Context>()
        return context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    }

    private fun primaryClipText(): String? =
        clipboard().primaryClip?.getItemAt(0)?.text?.toString()

    @Test
    fun copyPutsTextOnTheClipboard() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        ClipboardBridge(context).copy("hello")
        assertEquals("hello", primaryClipText())
    }

    @Test
    fun copyPreservesMultiLineText() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val text = "line one\nline two\n\nline four"
        ClipboardBridge(context).copy(text)
        assertEquals(text, primaryClipText())
    }
}

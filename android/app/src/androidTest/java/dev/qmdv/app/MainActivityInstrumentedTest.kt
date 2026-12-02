package dev.qmdv.app

import android.view.View
import android.webkit.WebView
import android.widget.TextView
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * On-device/emulator smoke tests (run by `android/test-android.ps1 -Instrumented`).
 *
 * These verify that the real `libqmdv_android.so` for the emulator ABI is
 * packaged, that the Rust renderers work through JNI, and that the activity
 * shell inflates and opens the navigation drawer.
 */
@RunWith(AndroidJUnit4::class)
class MainActivityInstrumentedTest {

    @Test
    fun nativeLibraryLoadsAndRendersMarkdown() {
        assertTrue(
            "libqmdv_android.so is missing for this ABI; build with -Target x86_64",
            NativeBridge.available
        )
        val json = NativeBridge.renderMarkdownJsonOrNull("# Title\n\nhello **world**", false)
        assertNotNull(json)
        assertTrue(json!!.contains("html"))
        assertTrue(json.contains("<h1"))
        assertTrue(json.contains("world"))
    }

    @Test
    fun nativeCodeRendererProducesNumberedHighlightedHtml() {
        assertTrue(NativeBridge.available)
        val html = NativeBridge.renderCodeHtmlOrNull("fn main() { println!(\"hi\"); }\n", "main.rs", true)
        assertNotNull(html)
        assertTrue(html!!.contains("qmdv-code-file"))
        assertTrue(html.contains("code-line"))
    }

    @Test
    fun nativeMarkdownRendererEmitsCodeBlockHeader() {
        assertTrue(NativeBridge.available)
        val json = NativeBridge.renderMarkdownJsonOrNull(
            "```rust:src/main.rs\nfn main() {}\n```",
            false
        )
        assertNotNull(json)
        assertTrue(json!!.contains("qmdv-code-header"))
        assertTrue(json.contains("src/main.rs"))
    }

    @Test
    fun welcomeTabRendersDocumentTextInTheWebView() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            var text = ""
            val deadline = System.currentTimeMillis() + 15_000
            while (System.currentTimeMillis() < deadline) {
                val latch = CountDownLatch(1)
                scenario.onActivity { activity ->
                    activity.findViewById<WebView>(R.id.webView).evaluateJavascript(
                        "(document.body && document.body.innerText) || ''"
                    ) { value ->
                        text = value ?: ""
                        latch.countDown()
                    }
                }
                assertTrue("WebView JS did not answer", latch.await(5, TimeUnit.SECONDS))
                if (text.contains("ようこそ") || text.contains("qmdv")) {
                    break
                }
                Thread.sleep(250)
            }
            assertTrue(
                "welcome document did not render (still the WebView error page?): $text",
                text.contains("ようこそ") || text.contains("qmdv")
            )
            assertTrue(
                "the error page must not be shown: $text",
                !text.contains("Webpage not available")
            )
            // welcome.md must be parsed as Markdown (a heading), not shown as
            // raw line-numbered source code.
            var heading = ""
            val headingLatch = CountDownLatch(1)
            scenario.onActivity { activity ->
                activity.findViewById<WebView>(R.id.webView).evaluateJavascript(
                    "(document.querySelector('h1') && document.querySelector('h1').innerText) || ''"
                ) { value ->
                    heading = value ?: ""
                    headingLatch.countDown()
                }
            }
            assertTrue("WebView JS did not answer", headingLatch.await(5, TimeUnit.SECONDS))
            assertTrue(
                "welcome.md was not rendered as Markdown (heading missing): $heading",
                heading.contains("qmdv") || heading.contains("ようこそ")
            )
        }
    }

    @Test
    fun activityLaunchesWithChromeAndBottomBar() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                assertNotNull(activity.findViewById<View>(R.id.toolbar))
                assertNotNull(activity.findViewById<WebView>(R.id.webView))
                assertNotNull(activity.findViewById<View>(R.id.appBarLayout))
                assertNotNull(activity.findViewById<View>(R.id.bottomChrome))
                assertNotNull(activity.findViewById<View>(R.id.bottomBar))
                assertEquals(
                    View.GONE,
                    activity.findViewById<View>(R.id.searchBar).visibility
                )
                assertEquals(
                    View.VISIBLE,
                    activity.findViewById<View>(R.id.bottomBar).visibility
                )
                // The permanent tab strip / drawer have been replaced by the
                // bottom operation bar and its sheets.
                assertEquals(
                    0,
                    activity.resources.getIdentifier("tabBar", "id", activity.packageName)
                )
                assertEquals(
                    0,
                    activity.resources.getIdentifier("drawerLayout", "id", activity.packageName)
                )
                val tabsButton = activity.findViewById<TextView>(R.id.bottomTabsButton)
                assertTrue(
                    "welcome tab missing: ${tabsButton.text}",
                    tabsButton.text.contains("1")
                )
            }
        }
    }
}

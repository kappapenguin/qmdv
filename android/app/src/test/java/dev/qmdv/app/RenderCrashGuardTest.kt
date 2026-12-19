package dev.qmdv.app

import android.content.Context
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Renderer crash-loop guard persisted across repeated `Activity.recreate()`. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class RenderCrashGuardTest {

    private fun prefs() = ApplicationProvider.getApplicationContext<Context>()
        .getSharedPreferences("crash_guard_test", Context.MODE_PRIVATE)

    @Test
    fun markedCrashUriStaysGuardedUntilExplicitlyCleared() {
        val prefs = prefs()
        prefs.edit().clear().commit()
        val guard = RenderCrashGuard(prefs)
        assertNull(guard.guardedKey())
        assertFalse(guard.isGuarded("content://qmdv/doc/big.md"))

        guard.mark("content://qmdv/doc/big.md")
        // Repeated checks (simulating recreation / rotation / fontScale) must
        // not consume the guard.
        repeat(3) {
            assertEquals("content://qmdv/doc/big.md", guard.guardedKey())
            assertTrue(guard.isGuarded("content://qmdv/doc/big.md"))
            assertFalse(guard.isGuarded("content://qmdv/doc/other.md"))
        }
        // Closing/reloading a different key leaves the guard intact; clearing
        // the matching key (explicit reload or committed tab close) drops it.
        guard.clearIf("content://qmdv/doc/other.md")
        assertTrue(guard.isGuarded("content://qmdv/doc/big.md"))
        guard.clearIf("content://qmdv/doc/big.md")
        assertNull(guard.guardedKey())
        assertFalse(guard.isGuarded("content://qmdv/doc/big.md"))

        // Blank URIs cannot be guarded.
        guard.mark(null)
        guard.mark("   ")
        assertNull(guard.guardedKey())
    }

    @Test
    fun crashGuardDoesNotExpireOnATimerWhileTheTabIsOpen() {
        val prefs = prefs()
        prefs.edit().clear().commit()
        val guard = RenderCrashGuard(prefs)

        guard.mark("content://qmdv/doc/big.md")
        repeat(3) { assertTrue(guard.isGuarded("content://qmdv/doc/big.md")) }

        // Even an old timestamp left in preferences by the removed 60s TTL
        // must not silently unguard a tab that is still in the session.
        val veryOld = System.currentTimeMillis() - 24L * 60L * 60L * 1000L
        prefs.edit()
            .putString(RenderCrashGuard.KEY_URI, "content://qmdv/doc/old.md")
            .putLong(RenderCrashGuard.KEY_AT_MS, veryOld)
            .commit()
        assertEquals("content://qmdv/doc/old.md", guard.guardedKey())
        assertTrue(guard.isGuarded("content://qmdv/doc/old.md"))

        guard.clearUnless("content://qmdv/doc/old.md")
        assertTrue("matching file keeps its guard", guard.isGuarded("content://qmdv/doc/old.md"))
        guard.clearUnless("content://qmdv/doc/another.md")
        assertNull("opening another file clears the guard", guard.guardedKey())

        guard.mark("content://qmdv/doc/clear.md")
        guard.clear()
        assertNull(guard.guardedKey())
    }

    @Test
    fun assetTabsUseAStableAssetKeyForTheCrashGuard() {
        val prefs = prefs()
        prefs.edit().clear().commit()
        val guard = RenderCrashGuard(prefs)

        val welcome = DocTab(
            id = 1L,
            uri = null,
            assetName = "welcome.md",
            name = "ようこそ",
            html = null,
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0,
            renderedDark = false
        )
        assertEquals("asset:welcome.md", crashGuardKey(welcome))

        val docUri = Uri.parse("content://qmdv/doc/big.md")
        val document = DocTab(
            id = 2L,
            uri = docUri,
            assetName = null,
            name = "big.md",
            html = null,
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0,
            renderedDark = false
        )
        assertEquals(docUri.toString(), crashGuardKey(document))

        val blankAsset = DocTab(
            id = 3L,
            uri = null,
            assetName = "   ",
            name = "blank",
            html = null,
            toc = emptyList(),
            scrollY = 0,
            searchQuery = "",
            renderToken = 0,
            renderedDark = false
        )
        assertNull(crashGuardKey(blankAsset))

        // An asset key is guarded repeatedly until it is cleared explicitly.
        guard.mark(crashGuardKey(welcome))
        assertTrue(guard.isGuarded("asset:welcome.md"))
        assertTrue(guard.isGuarded("asset:welcome.md"))
        guard.clearIf(crashGuardKey(welcome))
        assertFalse("asset guard must clear on explicit reload/close", guard.isGuarded("asset:welcome.md"))
    }
}

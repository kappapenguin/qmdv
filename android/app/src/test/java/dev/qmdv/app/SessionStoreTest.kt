package dev.qmdv.app

import android.net.Uri
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Pure logic tests for [SessionStore]: JSON round-trips, dedupe, caps and the
 * persisted-permission filter. `org.json` comes from Robolectric's Android
 * runtime, but nothing here needs an Activity, a WebView or a device.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SessionStoreTest {

    @get:Rule
    val folder = TemporaryFolder()

    @Test
    fun encodeDecodeRoundTripsTabsTreeAndRecent() {
        val state = SessionState(
            tabs = listOf(
                SavedTab("content://qmdv/doc/a.md", "a.md", 120),
                SavedTab("content://qmdv/doc/b.md", "b.md", 0)
            ),
            activeIndex = 1,
            treeRootUri = "content://qmdv/tree/docs",
            expandedTreeKeys = listOf(
                "content://qmdv/tree/docs/document/sub1",
                "content://qmdv/tree/docs/document/sub2"
            ),
            recent = listOf(
                SavedRecent("content://qmdv/doc/b.md", "b.md", false, 1_000L),
                SavedRecent("content://qmdv/tree/docs", "docs", true, 900L)
            )
        )

        assertEquals(state, SessionStore.decode(SessionStore.encode(state)))
    }

    @Test
    fun decodeRejectsMalformedOrUnknownPayloads() {
        assertEquals(SessionState(), SessionStore.decode(null))
        assertEquals(SessionState(), SessionStore.decode(""))
        assertEquals(SessionState(), SessionStore.decode("not json"))
        assertEquals(SessionState(), SessionStore.decode("""{"version":99,"tabs":[]}"""))
    }

    @Test
    fun encodeStoresOnlyContentUrisAndDropsDuplicateTabs() {
        val state = SessionState(
            tabs = listOf(
                SavedTab("content://qmdv/doc/a.md", "a.md", -5),
                SavedTab("content://qmdv/doc/a.md", "duplicate", 10),
                SavedTab("file:///sdcard/secret.md", "secret.md", 0),
                SavedTab("asset://welcome.md", "ようこそ", 0)
            )
        )
        val decoded = SessionStore.decode(SessionStore.encode(state))
        assertEquals(1, decoded.tabs.size)
        assertEquals("content://qmdv/doc/a.md", decoded.tabs[0].uri)
        // Negative scroll positions are clamped, never persisted.
        assertEquals(0, decoded.tabs[0].scrollY)
    }

    @Test
    fun tabsAreCappedAtTwenty() {
        val tabs = (0 until 25).map {
            SavedTab("content://qmdv/doc/$it.md", "$it.md", it)
        }
        val decoded = SessionStore.decode(
            SessionStore.encode(SessionState(tabs = tabs, activeIndex = 24))
        )
        assertEquals(SessionStore.MAX_TABS, decoded.tabs.size)
        // The newest tabs survive; the oldest five are dropped.
        assertEquals("content://qmdv/doc/5.md", decoded.tabs.first().uri)
        assertEquals("content://qmdv/doc/24.md", decoded.tabs.last().uri)
        assertEquals(19, decoded.activeIndex)
    }

    @Test
    fun tabsCapAlwaysKeepsTheActiveTab() {
        val tabs = (0 until 25).map {
            SavedTab("content://qmdv/doc/$it.md", "$it.md", it)
        }
        val decoded = SessionStore.decode(
            SessionStore.encode(SessionState(tabs = tabs, activeIndex = 2))
        )
        assertEquals(SessionStore.MAX_TABS, decoded.tabs.size)
        assertTrue(
            "the active tab must survive even when it is older than the window",
            decoded.tabs.any { it.uri == "content://qmdv/doc/2.md" }
        )
        // The oldest kept non-active tab gave way to the active one.
        assertFalse(decoded.tabs.any { it.uri == "content://qmdv/doc/5.md" })
        assertEquals("content://qmdv/doc/2.md", decoded.tabs[decoded.activeIndex].uri)
    }

    @Test
    fun expandedKeysKeepTheMostRecentlyAddedFifty() {
        val keys = (0 until 60).map { "content://qmdv/tree/root/document/d$it" }
        val decoded = SessionStore.decode(
            SessionStore.encode(SessionState(expandedTreeKeys = keys))
        )
        assertEquals(SessionStore.MAX_EXPANDED, decoded.expandedTreeKeys.size)
        assertEquals(keys[10], decoded.expandedTreeKeys.first())
        assertEquals(keys[59], decoded.expandedTreeKeys.last())
    }

    @Test
    fun recentEntriesAreDedupedAndCapped() {
        val entries = (0 until 25).map {
            SavedRecent("content://qmdv/doc/$it.md", "$it.md", false, it.toLong())
        } + SavedRecent("content://qmdv/doc/3.md", "duplicate", false, 999L)
        val decoded = SessionStore.decode(
            SessionStore.encode(SessionState(recent = entries))
        )
        assertEquals(SessionStore.MAX_RECENT, decoded.recent.size)
        assertEquals("content://qmdv/doc/0.md", decoded.recent.first().uri)
    }

    @Test
    fun addRecentMovesAnExistingEntryToTheFront() {
        val existing = listOf(
            SavedRecent("content://qmdv/doc/a.md", "a.md", false, 300L),
            SavedRecent("content://qmdv/doc/b.md", "b.md", false, 200L)
        )
        val updated = SessionStore.addRecent(
            existing,
            SavedRecent("content://qmdv/doc/b.md", "b.md", false, 400L)
        )
        assertEquals(2, updated.size)
        assertEquals("content://qmdv/doc/b.md", updated[0].uri)
        assertEquals(400L, updated[0].openedAtMs)
        assertEquals("content://qmdv/doc/a.md", updated[1].uri)
    }

    @Test
    fun addRecentCapsAndRejectsNonContentUris() {
        val existing = (0 until 20).map {
            SavedRecent("content://qmdv/doc/$it.md", "$it.md", false, it.toLong())
        }
        val updated = SessionStore.addRecent(
            existing,
            SavedRecent("content://qmdv/doc/new.md", "new.md", false, 500L)
        )
        assertEquals(SessionStore.MAX_RECENT, updated.size)
        assertEquals("content://qmdv/doc/new.md", updated.first().uri)
        assertEquals("content://qmdv/doc/18.md", updated.last().uri)

        val unchanged = SessionStore.addRecent(
            emptyList(),
            SavedRecent("file:///etc/passwd", "passwd", false, 1L)
        )
        assertTrue(unchanged.isEmpty())
    }

    @Test
    fun filterDropsRevokedUrisAndRepairsTheActiveIndex() {
        val state = SessionState(
            tabs = listOf(
                SavedTab("content://qmdv/doc/a.md", "a.md", 10),
                SavedTab("content://qmdv/doc/b.md", "b.md", 20),
                SavedTab("content://qmdv/doc/c.md", "c.md", 30)
            ),
            activeIndex = 1,
            treeRootUri = "content://qmdv/tree/docs",
            expandedTreeKeys = listOf("content://qmdv/tree/docs/document/sub"),
            recent = listOf(
                SavedRecent("content://qmdv/doc/a.md", "a.md", false, 1L),
                SavedRecent("content://qmdv/doc/gone.md", "gone.md", false, 2L)
            )
        )
        val allowed = setOf(
            "content://qmdv/doc/a.md",
            "content://qmdv/doc/c.md"
        )

        val filtered = SessionStore.filter(state) { it in allowed }

        assertEquals(2, filtered.tabs.size)
        assertEquals("content://qmdv/doc/a.md", filtered.tabs[0].uri)
        assertEquals("content://qmdv/doc/c.md", filtered.tabs[1].uri)
        // The saved active tab (b.md) was revoked; fall back to the first row.
        assertEquals(0, filtered.activeIndex)
        assertNull(filtered.treeRootUri)
        assertTrue(filtered.expandedTreeKeys.isEmpty())
        assertEquals(1, filtered.recent.size)
        assertEquals("content://qmdv/doc/a.md", filtered.recent[0].uri)
    }

    @Test
    fun filterKeepsTheActiveIndexWhenItsTabSurvives() {
        val state = SessionState(
            tabs = listOf(
                SavedTab("content://qmdv/doc/a.md", "a.md", 0),
                SavedTab("content://qmdv/doc/b.md", "b.md", 0),
                SavedTab("content://qmdv/doc/c.md", "c.md", 0)
            ),
            activeIndex = 2
        )
        val filtered = SessionStore.filter(state) {
            it != "content://qmdv/doc/b.md"
        }
        assertEquals(2, filtered.tabs.size)
        assertEquals(1, filtered.activeIndex)
        assertEquals("content://qmdv/doc/c.md", filtered.tabs[filtered.activeIndex].uri)
    }

    @Test
    fun aPersistedTreeGrantCoversDocumentsInsideTheTree() {
        val tree =
            "content://com.android.externalstorage.documents/tree/primary%3ADocuments"
        val child = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADocuments/document/primary%3ADocuments%2Fnote.md"
        val other = "content://com.android.externalstorage.documents" +
            "/tree/primary%3AOther/document/primary%3AOther%2Fnote.md"

        // The raw tree URI (what SAF persists) and any document below it are
        // granted; an unrelated tree / non-tree document is not.
        assertTrue(SessionStore.isGrantedUri(tree, setOf(tree)))
        assertTrue(SessionStore.isGrantedUri(child, setOf(tree)))
        assertFalse(SessionStore.isGrantedUri(other, setOf(tree)))
        assertFalse(SessionStore.isGrantedUri("content://qmdv/doc/a.md", setOf(tree)))

        // Legacy sessions stored a document URI; normalise it back to the tree.
        assertEquals(
            Uri.parse(tree),
            SessionStore.treeUriOf(Uri.parse(child))
        )
        assertEquals(Uri.parse(tree), SessionStore.treeUriOf(Uri.parse(tree)))
    }

    @Test
    fun saveAndLoadRoundTripThroughTheFile() {
        val file = folder.newFile("session_v1.json")
        val state = SessionState(
            tabs = listOf(SavedTab("content://qmdv/doc/a.md", "a.md", 42)),
            activeIndex = 0,
            recent = listOf(SavedRecent("content://qmdv/doc/a.md", "a.md", false, 7L))
        )

        SessionStore.save(file, state)

        assertEquals(state, SessionStore.load(file) { true })
        assertEquals(
            emptyList<SavedTab>(),
            SessionStore.load(file) { false }!!.tabs
        )
    }

    @Test
    fun loadReturnsNullForAMissingFile() {
        assertNull(SessionStore.load(folder.newFolder("empty").resolve("session_v1.json")))
    }
}

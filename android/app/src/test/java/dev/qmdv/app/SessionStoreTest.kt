package dev.qmdv.app

import android.net.Uri
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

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
        val recentDoc = "content://qmdv/doc/b.md"
        val recentTree = "content://qmdv/tree/docs"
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
                SavedRecent(
                    recentDoc,
                    "b.md",
                    false,
                    1_000L,
                    parentKey = SessionStore.deriveParentKey(recentDoc)
                ),
                SavedRecent(
                    recentTree,
                    "docs",
                    true,
                    900L,
                    parentKey = SessionStore.deriveParentKey(recentTree)
                )
            )
        )

        assertEquals(state, SessionStore.decode(SessionStore.encode(state)))
    }

    @Test
    fun decodeRejectsMalformedOrUnknownPayloads() {
        assertEquals(SessionState(), SessionStore.decode(null))
        assertEquals(SessionState(), SessionStore.decode(""))
        assertEquals(SessionState(), SessionStore.decode("not json"))
    }

    @Test
    fun decodeRejectsWrongOrMissingSchemaVersion() {
        val tabs = """[{"uri":"content://qmdv/doc/a.md","name":"a.md","scrollY":0}]"""
        assertEquals(
            SessionState(),
            SessionStore.decode("""{"version":1,"tabs":$tabs}""")
        )
        assertEquals(
            SessionState(),
            SessionStore.decode("""{"version":3,"tabs":$tabs}""")
        )
        assertEquals(
            SessionState(),
            SessionStore.decode("""{"tabs":$tabs}""")
        )
        assertTrue(
            SessionStore.decode("""{"version":${SessionStore.VERSION},"tabs":$tabs}""")
                .tabs.isNotEmpty()
        )
    }

    @Test
    fun encodeWritesCurrentSchemaVersionAndFileName() {
        assertEquals("session.json", SessionStore.FILE_NAME)
        val json = JSONObject(SessionStore.encode(SessionState()))
        assertEquals(2, json.getInt("version"))
    }

    @Test
    fun decodeStrictReturnsNullForEmptyMalformedWrongVersionOrNonObjectRoot() {
        val tabs = """[{"uri":"content://qmdv/doc/a.md","name":"a.md","scrollY":0}]"""
        for (bad in listOf(
            null,
            "",
            "   ",
            "\uFEFF",
            "not json",
            "{\"version\":2,",
            "[]",
            "null",
            "123",
            "\"text\"",
            """{"version":1,"tabs":$tabs}""",
            """{"version":3,"tabs":$tabs}""",
            """{"version":"2","tabs":$tabs}""",
            """{"tabs":$tabs}"""
        )) {
            assertNull("decodeStrict must reject: $bad", SessionStore.decodeStrict(bad))
        }
        val decoded = SessionStore.decodeStrict(
            """{"version":${SessionStore.VERSION},"tabs":$tabs}"""
        )
        assertNotNull(decoded)
        assertEquals(1, decoded!!.tabs.size)
        // A BOM / surrounding whitespace is tolerated for a valid payload.
        assertNotNull(
            SessionStore.decodeStrict(
                "\uFEFF  {\"version\":${SessionStore.VERSION},\"tabs\":$tabs}  "
            )
        )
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

        // A tree-scoped document URI normalises back to its tree URI.
        assertEquals(
            Uri.parse(tree),
            SessionStore.treeUriOf(Uri.parse(child))
        )
        assertEquals(Uri.parse(tree), SessionStore.treeUriOf(Uri.parse(tree)))
    }

    @Test
    fun recentParentKeysAreStableAndRoundTripInV2() {
        val uri = "content://com.android.externalstorage.documents" +
            "/tree/primary%3Awork/document/primary%3Awork%2Fa%2Fnotes%2F1.md"
        val keyA = SessionStore.deriveParentKey(uri)
        assertEquals(
            "com.android.externalstorage.documents|primary|work/a/notes",
            keyA
        )
        val saved = SavedRecent(
            uri = uri,
            name = "1.md",
            isFolder = false,
            openedAtMs = 5L,
            parentDir = "notes",
            parentKey = keyA
        )
        val decoded = SessionStore.decode(
            SessionStore.encode(SessionState(recent = listOf(saved)))
        )
        assertEquals(saved, decoded.recent[0])
        assertEquals("notes", SessionStore.parentDirLabel(decoded.recent[0]))
        assertEquals(keyA, SessionStore.parentDirKey(decoded.recent[0]))

        val keyB = SessionStore.deriveParentKey(
            "content://com.android.externalstorage.documents/tree/primary%3Awork" +
                "/document/primary%3Awork%2Fb%2Fnotes%2F2.md"
        )
        assertNotEquals("distinct folders with the same label stay distinct", keyA, keyB)
        assertNotEquals(
            "same tree id under a different authority must not collide",
            keyA,
            SessionStore.deriveParentKey(
                "content://com.other.documents/tree/primary%3Awork" +
                    "/document/primary%3Awork%2Fa%2Fnotes%2F1.md"
            )
        )
    }

    @Test
    fun sameFileOpenedViaOpenDocumentOrDifferentTreeRootsHasOneParentKey() {
        val openDocument = "content://com.android.externalstorage.documents" +
            "/document/primary%3Awork%2Fnotes%2Freadme.md"
        val treeRootA = "content://com.android.externalstorage.documents" +
            "/tree/primary%3Awork/document/primary%3Awork%2Fnotes%2Freadme.md"
        val treeRootB = "content://com.android.externalstorage.documents" +
            "/tree/primary%3Awork%2Fnotes/document/primary%3Awork%2Fnotes%2Freadme.md"
        val expected = "com.android.externalstorage.documents|primary|work/notes"
        assertEquals(expected, SessionStore.deriveParentKey(openDocument))
        assertEquals(expected, SessionStore.deriveParentKey(treeRootA))
        assertEquals(expected, SessionStore.deriveParentKey(treeRootB))

        // A file sitting directly under a volume root (`primary:`) has no
        // parent folder: never leak `"primary:"` as its display label.
        val volumeRootFile = "content://com.android.externalstorage.documents" +
            "/tree/primary%3A/document/primary%3Aa.md"
        assertEquals("", SessionStore.deriveParentDirLabel(volumeRootFile))
        assertEquals(
            "com.android.externalstorage.documents|primary|",
            SessionStore.deriveParentKey(volumeRootFile)
        )

        // All three URIs persist and round-trip the same directory group key.
        val saved = listOf(openDocument, treeRootA, treeRootB).mapIndexed { index, uri ->
            SavedRecent(
                uri = uri,
                name = "readme.md",
                isFolder = false,
                openedAtMs = (3 - index).toLong(),
                parentDir = "notes",
                parentKey = SessionStore.deriveParentKey(uri)
            )
        }
        val decoded = SessionStore.decode(
            SessionStore.encode(SessionState(recent = saved))
        )
        assertEquals(3, decoded.recent.size)
        assertTrue(decoded.recent.all { it.parentKey == expected })
    }

    @Test
    fun saveAndLoadRoundTripThroughTheFile() {
        val file = folder.newFile(SessionStore.FILE_NAME)
        val recentUri = "content://qmdv/doc/a.md"
        val state = SessionState(
            tabs = listOf(SavedTab("content://qmdv/doc/a.md", "a.md", 42)),
            activeIndex = 0,
            recent = listOf(
                SavedRecent(
                    recentUri,
                    "a.md",
                    false,
                    7L,
                    parentKey = SessionStore.deriveParentKey(recentUri)
                )
            )
        )

        SessionStore.save(file, state)

        assertEquals(state, SessionStore.load(file) { true })
        assertEquals(
            emptyList<SavedTab>(),
            SessionStore.load(file) { false }!!.tabs
        )
    }

    @Test
    fun parentDirRoundTrips() {
        val state = SessionState(
            recent = listOf(
                SavedRecent(
                    "content://qmdv/doc/notes/a.md",
                    "a.md",
                    false,
                    10L,
                    parentDir = "notes"
                )
            )
        )
        val decoded = SessionStore.decode(SessionStore.encode(state))
        assertEquals("notes", decoded.recent.first().parentDir)
    }

    @Test
    fun deleteLegacySessionFileRemovesStaleV1AndV2FilesAndKeepsCurrent() {
        val dir = folder.newFolder("files")
        val legacyV1 = File(dir, "session_v1.json").apply { writeText("{}") }
        val legacyV1Tmp = File(dir, "session_v1.json.tmp").apply { writeText("{}") }
        val legacyV2 = File(dir, "session_v2.json").apply { writeText("{}") }
        val legacyV2Tmp = File(dir, "session_v2.json.tmp").apply { writeText("{}") }
        val current = File(dir, SessionStore.FILE_NAME).apply { writeText("{}") }

        SessionStore.deleteLegacySessionFile(dir)

        assertFalse("stale session_v1.json must be removed", legacyV1.exists())
        assertFalse("stale session_v1.json.tmp must be removed", legacyV1Tmp.exists())
        assertFalse("stale session_v2.json must be removed", legacyV2.exists())
        assertFalse("stale session_v2.json.tmp must be removed", legacyV2Tmp.exists())
        assertTrue("current session.json must be kept", current.isFile)
        // Idempotent when no legacy file remains.
        SessionStore.deleteLegacySessionFile(dir)
        assertTrue(current.isFile)
    }

    @Test
    fun loadReplacesBrokenJsonWithEmptyV2SessionJson() {
        val dir = folder.newFolder("corrupt-json")
        val file = File(dir, SessionStore.FILE_NAME).apply {
            writeText("{broken json")
        }

        assertEquals(SessionState(), SessionStore.load(file))

        assertTrue("broken session.json must be recreated", file.isFile)
        val raw = file.readText(Charsets.UTF_8)
        val json = JSONObject(raw)
        assertEquals(SessionStore.VERSION, json.getInt("version"))
        assertEquals(SessionState(), SessionStore.decodeStrict(raw))
        assertFalse(File(dir, "${SessionStore.FILE_NAME}.tmp").exists())
    }

    @Test
    fun loadReplacesWrongVersionOrNonObjectSessionJsonWithEmptyV2() {
        val tabs = """[{"uri":"content://qmdv/doc/a.md","name":"a.md","scrollY":0}]"""
        for (payload in listOf(
            """{"version":1,"tabs":$tabs}""",
            """{"version":99,"tabs":$tabs}""",
            """{"tabs":$tabs}""",
            "[]",
            ""
        )) {
            val dir = folder.newFolder()
            val file = File(dir, SessionStore.FILE_NAME).apply { writeText(payload) }

            assertEquals("payload=$payload", SessionState(), SessionStore.load(file))

            assertTrue("payload=$payload", file.isFile)
            val raw = file.readText(Charsets.UTF_8)
            val json = JSONObject(raw)
            assertEquals(SessionStore.VERSION, json.getInt("version"))
            assertEquals(SessionState(), SessionStore.decodeStrict(raw))
        }
    }

    @Test
    fun parentDirLabelDerivesFromSafDocumentAndTreeUris() {
        val safFile = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADocuments/document/" +
            "primary%3ADocuments%2Fnotes%2Freadme.md"
        assertEquals("notes", SessionStore.deriveParentDirLabel(safFile))

        val safRootFile = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADocuments/document/" +
            "primary%3ADocuments%2Freadme.md"
        assertEquals("Documents", SessionStore.deriveParentDirLabel(safRootFile))

        val safTree = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADocuments%2Fnotes"
        // A tree folder's parent label is the folder that contains it.
        assertEquals("Documents", SessionStore.deriveParentDirLabel(safTree))
        assertEquals(
            "Documents",
            SessionStore.deriveParentDirLabel(
                "content://com.android.externalstorage.documents/tree/primary%3ADocuments"
            )
        )

        assertEquals("notes", SessionStore.deriveParentDirLabel("content://qmdv/doc/notes/a.md"))
        // SAF structural segments must never be shown as a parent folder label.
        assertEquals(
            "",
            SessionStore.deriveParentDirLabel("content://qmdv.provider/document/primary%3ADocuments")
        )
        assertEquals(
            "",
            SessionStore.deriveParentDirLabel("content://qmdv.provider/tree/document")
        )
        assertEquals("", SessionStore.deriveParentDirLabel(""))
        // Explicit recorded parentDir wins over derivation.
        assertEquals(
            "記録済み",
            SessionStore.parentDirLabel(
                SavedRecent(safFile, "readme.md", false, 1L, parentDir = "記録済み")
            )
        )
    }

    @Test
    fun safFolderNamesDocumentAndTreeAreKeptInDocumentIds() {
        val docInDocumentFolder = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADownload/document/" +
            "primary%3ADownload%2Fdocument%2Fa.md"
        val docInTreeFolder = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADownload/document/" +
            "primary%3ADownload%2Ftree%2Fa.md"
        val sibling = "content://com.android.externalstorage.documents" +
            "/tree/primary%3ADownload/document/primary%3ADownload%2Fb.md"
        assertEquals("document", SessionStore.deriveParentDirLabel(docInDocumentFolder))
        assertEquals("tree", SessionStore.deriveParentDirLabel(docInTreeFolder))
        assertEquals("Download", SessionStore.deriveParentDirLabel(sibling))
        assertNotEquals(
            "a folder named document must not group with its parent Download",
            SessionStore.deriveParentKey(docInDocumentFolder),
            SessionStore.deriveParentKey(sibling)
        )
        assertNotEquals(
            "a folder named tree must not group with its parent Download",
            SessionStore.deriveParentKey(docInTreeFolder),
            SessionStore.deriveParentKey(sibling)
        )
        // Real SAF URI structural segments still never become folder labels.
        assertEquals(
            "",
            SessionStore.deriveParentDirLabel("content://qmdv.provider/tree/document")
        )
    }

    @Test
    fun loadReturnsNullForAMissingFile() {
        assertNull(SessionStore.load(folder.newFolder("empty").resolve(SessionStore.FILE_NAME)))
    }
}

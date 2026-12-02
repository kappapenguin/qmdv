package dev.qmdv.app

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Pure model helpers shared by the Android UI. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class UiModelsTest {

    @Test
    fun tocItemsKeepTheirLevelAndSlug() {
        val item = TocItem(level = 2, text = "概要", slug = "概要")
        assertEquals(2, item.level)
        assertEquals("概要", item.text)
        assertEquals("概要", item.slug)
    }

    @Test
    fun drawerModeHasTheOutlineTreeAndRecentLists() {
        assertEquals(3, DrawerMode.entries.size)
        assertTrue(DrawerMode.entries.contains(DrawerMode.OUTLINE))
        assertTrue(DrawerMode.entries.contains(DrawerMode.TREE))
        assertTrue(DrawerMode.entries.contains(DrawerMode.RECENT))
    }

    @Test
    fun themeModeRoundTripsThroughItsPersistedKey() {
        assertEquals(4, ThemeMode.entries.size)
        assertEquals(ThemeMode.SYSTEM, ThemeMode.fromKey("system"))
        assertEquals(ThemeMode.LIGHT, ThemeMode.fromKey("light"))
        assertEquals(ThemeMode.DARK, ThemeMode.fromKey("dark"))
        assertEquals(ThemeMode.AMOLED, ThemeMode.fromKey("amoled"))
        // Unknown / missing values fall back to the OS setting.
        assertEquals(ThemeMode.SYSTEM, ThemeMode.fromKey(null))
        assertEquals(ThemeMode.SYSTEM, ThemeMode.fromKey("sepia"))
    }

    @Test
    fun treeRowsExposeDirectoryState() {
        val row = TreeRow(
            uri = android.net.Uri.parse("content://qmdv/docs"),
            name = "docs",
            depth = 1,
            isDirectory = true,
            expanded = false,
            key = "docs"
        )
        assertTrue(row.isDirectory)
        assertEquals(1, row.depth)
        assertEquals("docs", row.key)
    }

    @Test
    fun dpScalesWithTheDisplayDensity() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val density = context.resources.displayMetrics.density
        assertEquals((16 * density + 0.5f).toInt(), dp(context, 16))
        assertEquals(0, dp(context, 0))
    }

    @Test
    fun cachedEntriesCarryTheSafMetadataOnce() {
        val entry = CachedEntry(
            uri = android.net.Uri.parse("content://qmdv/tree/root/document/docs"),
            name = "docs",
            isDirectory = true
        )
        assertTrue(entry.isDirectory)
        assertEquals("docs", entry.name)
        assertEquals("content://qmdv/tree/root/document/docs", entry.uri.toString())
    }

    @Test
    fun recentEntriesDefaultToFiles() {
        val entry = RecentEntry("a.md", android.net.Uri.parse("content://qmdv/doc/a.md"))
        assertEquals(false, entry.isFolder)
        assertTrue(RecentEntry("docs", entry.uri, isFolder = true).isFolder)
    }

    @Test
    fun outlineAdapterHighlightsTheActiveSlugAndReturnsItsIndex() {
        val adapter = OutlineAdapter {}
        adapter.submit(
            listOf(
                TocItem(level = 1, text = "概要", slug = "概要"),
                TocItem(level = 2, text = "使い方", slug = "使い方"),
                TocItem(level = 2, text = "詳細", slug = "詳細")
            )
        )

        assertEquals(1, adapter.setActiveSlug("使い方"))
        assertEquals("使い方", adapter.activeSlug())
        assertEquals(2, adapter.setActiveSlug("詳細"))
        // An unknown / null heading clears the highlight but still reports -1.
        assertEquals(-1, adapter.setActiveSlug("存在しない"))
        assertEquals(null, adapter.activeSlug())
        assertEquals(-1, adapter.setActiveSlug(null))
    }

    @Test
    fun outlineSubmitKeepsAStillValidHighlight() {
        val adapter = OutlineAdapter {}
        val first = listOf(
            TocItem(level = 1, text = "概要", slug = "概要"),
            TocItem(level = 2, text = "使い方", slug = "使い方")
        )
        adapter.submit(first)
        adapter.setActiveSlug("使い方")

        adapter.submit(first)
        assertEquals("使い方", adapter.activeSlug())

        adapter.submit(first.take(1))
        assertEquals(null, adapter.activeSlug())
    }

    @Test
    fun treeFilterIgnoresCaseAndFlattensTheHierarchy() {
        val rows = listOf(
            TreeRow(android.net.Uri.parse("content://qmdv/docs"), "Docs", 0, true, true, "a"),
            TreeRow(android.net.Uri.parse("content://qmdv/a.md"), "a.md", 1, false, false, "b"),
            TreeRow(android.net.Uri.parse("content://qmdv/a.png"), "a.png", 2, false, false, "c")
        )
        val filtered = filterTreeRows(rows, "dOc")
        assertEquals(1, filtered.size)
        assertEquals("Docs", filtered[0].name)
        assertEquals("matched rows are flattened", 0, filtered[0].depth)
        assertEquals(rows, filterTreeRows(rows, "  "))
        assertTrue(filterTreeRows(rows, "missing").isEmpty())
    }

    @Test
    fun treeAdapterFilterChangesTheVisibleItemCount() {
        val rows = listOf(
            TreeRow(android.net.Uri.parse("content://qmdv/readme.md"), "readme.md", 0, false, false, "a"),
            TreeRow(android.net.Uri.parse("content://qmdv/image.png"), "image.png", 0, false, false, "b")
        )
        val adapter = TreeAdapter {}
        adapter.submit(rows)
        assertEquals(2, adapter.itemCount)
        adapter.setFilter("READ")
        assertEquals(1, adapter.itemCount)
        adapter.setFilter("")
        assertEquals(2, adapter.itemCount)
    }

    @Test
    fun tocFilterIgnoresCaseAndFlattensLevels() {
        val items = listOf(
            TocItem(level = 2, text = "使い方", slug = "使い方"),
            TocItem(level = 3, text = "詳細", slug = "詳細")
        )
        val filtered = filterTocItems(items, "使い")
        assertEquals(1, filtered.size)
        assertEquals(1, filtered[0].level)
        assertEquals(items, filterTocItems(items, ""))
    }

    @Test
    fun outlineAdapterFilterChangesTheVisibleItemCount() {
        val adapter = OutlineAdapter {}
        adapter.submit(
            listOf(
                TocItem(level = 1, text = "概要", slug = "概要"),
                TocItem(level = 2, text = "使い方", slug = "使い方")
            )
        )
        assertEquals(2, adapter.itemCount)
        adapter.setFilter("概要")
        assertEquals(1, adapter.itemCount)
        assertEquals(-1, adapter.setActiveSlug("使い方"))
        adapter.setFilter("")
        assertEquals(2, adapter.itemCount)
        assertEquals(1, adapter.setActiveSlug("使い方"))
    }

    @Test
    fun withAlphaReplacesOnlyTheAlphaChannel() {
        assertEquals(0x22ABCDEF, withAlpha(0xFFABCDEF.toInt(), 0x22))
        assertEquals(0x00ABCDEF, withAlpha(0xFFABCDEF.toInt(), 0x00))
        // Bits above the alpha channel are discarded.
        assertEquals(0x80ABCDEF.toInt(), withAlpha(0x7FABCDEF, 0x80))
    }
}
